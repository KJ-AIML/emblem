//! P0 spike: a GPUI window that hosts WKWebView pages as native child views.
//!
//! Proves, for Task 15 to port:
//! 1. getting the NSWindow / GPUI's NSView from a GPUI `Window` via `raw-window-handle`;
//! 2. placing a WKWebView subview at a GPUI element's bounds on every frame (flipped y);
//! 3. a borderless NSPanel child window above the content that follows moves and resizes;
//! 4. `⌘L` reaching the GPUI field through an NSMenu key equivalent while the page is first
//!    responder, and focus going back to the page (Tab, or a click on the page).
//!
//! Usage:
//!   p0-host                 open the window (one page)
//!   p0-host --views 10      ten web views, nine hidden (for the memory measurement)
//!   p0-host --views 0       no web view: GPUI + panel baseline (memory measurement only)
//!   --shared-config         one WKWebViewConfiguration for every view (memory experiments)
//!   --distinct-sites        view i loads one of ten different sites instead of example.com
//!   p0-host --selftest      run every check programmatically, print PASS/FAIL, exit
//!   p0-host --screenshot F  wait for the page, write a PNG of the window + overlay to F, exit

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    App, AsyncApp, Bounds, Context, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    Focusable, KeyBinding, Menu, MenuItem, MouseButton, MouseDownEvent, Pixels, UTF16Selection,
    Window, WindowBounds, WindowHandle, WindowOptions, actions, canvas, div, prelude::*, px, rgb,
    size,
};
use gpui_platform::application;
use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::AnyObject,
};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSColor, NSEvent, NSEventModifierFlags, NSEventType,
    NSPanel, NSResponder, NSView, NSWindow, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSProcessInfo, NSRect, NSSize, NSString, NSURL, NSURLRequest};
use objc2_web_kit::{WKUserScript, WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

actions!(p0, [FocusField, FocusPage, Backspace, Quit]);

const PAGE_URL: &str = "https://example.com";
/// `--distinct-sites`: page i loads DISTINCT_SITES[i % 10] instead of PAGE_URL.
const DISTINCT_SITES: [&str; 10] = [
    "https://example.com",
    "https://example.org",
    "https://example.net",
    "https://www.iana.org",
    "https://www.wikipedia.org",
    "https://www.rust-lang.org",
    "https://www.w3.org",
    "https://www.apple.com",
    "https://developer.mozilla.org",
    "https://news.ycombinator.com",
];
const FIELD_HEIGHT: f32 = 40.0;
const PANEL_SIZE: NSSize = NSSize::new(300.0, 200.0);
const PANEL_GAP: f64 = 10.0; // panel top sits this far below the field
const PANEL_INSET: f64 = 10.0; // and this far in from the slot's left edge

// Test-only page script: mirrors the last keydown into document.title so the selftest can
// see, from the app side, whether the page received a key. It handles (preventDefault) `q`
// only, so the selftest can tell "page handled the key" from "page ignored it".
const KEY_PROBE_JS: &str = "(function(){var n=0;document.addEventListener('keydown',function(e){n++;if(e.key==='q'){e.preventDefault();}document.title='key:'+e.key+':'+(e.metaKey?'meta':'')+':'+n;},true);})();";

// ---------------------------------------------------------------------------------------------
// WKWebView subclass: tells the app when the page takes first responder (a click on the page),
// so GPUI moves its focus to the page slot. GPUI has no hook for "a foreign NSView took the
// keyboard".
// ---------------------------------------------------------------------------------------------

thread_local! {
    static ON_PAGE_FOCUS: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

define_class!(
    // SAFETY: WKWebView's superclass chain is NSView -> NSResponder -> NSObject; we add no ivars
    // and override one NSResponder method, calling super first.
    #[unsafe(super(WKWebView, NSView, NSResponder, objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemP0PageView"]
    struct PageView;

    impl PageView {
        // SAFETY: the signature matches NSResponder's `- (BOOL)becomeFirstResponder`.
        #[unsafe(method(becomeFirstResponder))]
        fn become_first_responder(&self) -> bool {
            // SAFETY: forwarding the same selector, with no arguments, to WKWebView.
            let accepted: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if accepted {
                // Clone out first so the hook can't re-enter the RefCell borrow.
                let hook = ON_PAGE_FOCUS.with(|slot| slot.borrow().clone());
                if let Some(hook) = hook {
                    hook();
                }
            }
            accepted
        }
    }
);

impl PageView {
    fn new(mtm: MainThreadMarker, config: &WKWebViewConfiguration) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: initWithFrame:configuration: is WKWebView's designated initializer; `this` is
        // a freshly allocated PageView (a WKWebView subclass) and `config` is a live object.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO, configuration: config] }
    }
}

// ---------------------------------------------------------------------------------------------
// Native side: GPUI's NSView and NSWindow, the web views, and the overlay panel.
// ---------------------------------------------------------------------------------------------

struct Native {
    gpui_view: Retained<NSView>,
    window: Retained<NSWindow>,
    pages: Vec<Retained<PageView>>,
    panel: Retained<NSPanel>,
    /// Last slot bounds GPUI laid out, in GPUI's top-left coordinates (for the selftest).
    slot: Cell<Option<Bounds<Pixels>>>,
    /// When false, a click on the field does NOT call makeFirstResponder(gpui_view). The
    /// selftest turns it off once to observe what AppKit does on its own.
    click_takes_first_responder: Cell<bool>,
}

/// How the web views are built (memory experiments).
#[derive(Clone, Copy)]
struct PageOptions {
    count: usize,
    key_probe: bool,
    /// One WKWebViewConfiguration (and so one process pool / data store) for every view.
    shared_config: bool,
    /// Ten different sites instead of example.com for every view.
    distinct_sites: bool,
}

impl Native {
    fn attach(window: &Window, options: PageOptions) -> Self {
        let mtm = MainThreadMarker::new().expect("GPUI builds windows on the main thread");

        // 1. GPUI window -> NSView -> NSWindow. Fully qualified: gpui::Window also has an
        //    inherent `window_handle()` returning its own AnyWindowHandle.
        let raw = HasWindowHandle::window_handle(window)
            .expect("GPUI window has a native handle")
            .as_raw();
        let RawWindowHandle::AppKit(appkit) = raw else {
            panic!("expected an AppKit window handle, got {raw:?}");
        };
        // SAFETY: on macOS GPUI hands out its GPUIView (an NSView subclass, a subview of the
        // window's contentView) as `ns_view`. It lives as long as the window; we retain it.
        let gpui_view: Retained<NSView> =
            unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>()) }
                .expect("non-null ns_view");
        let ns_window = gpui_view
            .window()
            .expect("GPUI's view is already in its NSWindow");

        // 2. Web views, added as subviews of GPUI's view. Frames are set on every frame by
        //    `place`. All but the first are hidden (the "ten views, nine hidden" case).
        let make_config = || {
            // SAFETY: plain WebKit object construction and configuration on the main thread.
            unsafe {
                let config = WKWebViewConfiguration::new(mtm);
                if options.key_probe {
                    let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                        WKUserScript::alloc(mtm),
                        &NSString::from_str(KEY_PROBE_JS),
                        WKUserScriptInjectionTime::AtDocumentEnd,
                        true,
                    );
                    config.userContentController().addUserScript(&script);
                }
                config
            }
        };
        let shared = options.shared_config.then(make_config);
        let mut pages = Vec::with_capacity(options.count);
        for index in 0..options.count {
            let config = shared.clone().unwrap_or_else(make_config);
            let url = if options.distinct_sites {
                DISTINCT_SITES[index % DISTINCT_SITES.len()]
            } else {
                PAGE_URL
            };
            let page = PageView::new(mtm, &config);
            let url = NSURL::URLWithString(&NSString::from_str(url)).expect("valid URL");
            // SAFETY: loading a request in a live WKWebView on the main thread.
            unsafe { page.loadRequest(&NSURLRequest::requestWithURL(&url)) };
            page.setHidden(index != 0);
            gpui_view.addSubview(&page);
            pages.push(page);
        }

        // 3. Overlay: a borderless, non-activating panel attached as a child window, so AppKit
        //    keeps it above the parent and moves it with the parent.
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            NSRect::new(NSPoint::ZERO, PANEL_SIZE),
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.95, 0.42, 0.16, 1.0,
        )));
        panel.setHasShadow(true);
        // NSPanel hides itself when the app deactivates by default; an overlay must not.
        panel.setHidesOnDeactivate(false);
        // SAFETY: we own the panel through `Retained`; AppKit must not release it on close.
        unsafe { panel.setReleasedWhenClosed(false) };
        // SAFETY: both windows are live; the parent retains the child until it is removed.
        unsafe { ns_window.addChildWindow_ordered(&panel, NSWindowOrderingMode::Above) };

        Self {
            gpui_view,
            window: ns_window,
            pages,
            panel,
            slot: Cell::new(None),
            click_takes_first_responder: Cell::new(true),
        }
    }

    /// Called from the slot's prepaint on every GPUI frame. GPUI bounds are top-left origin;
    /// GPUIView is not flipped, so y is measured from the view's bottom.
    fn place(&self, slot: Bounds<Pixels>) {
        self.slot.set(Some(slot));
        let frame = self.slot_rect_in_view(slot);
        for page in &self.pages {
            if page.frame() != frame {
                page.setFrame(frame);
            }
        }
        let panel_frame = self.panel_rect_on_screen(slot);
        if self.panel.frame() != panel_frame {
            self.panel.setFrame_display(panel_frame, true);
        }
    }

    fn slot_rect_in_view(&self, slot: Bounds<Pixels>) -> NSRect {
        let view_height = self.gpui_view.bounds().size.height;
        let x = f64::from(f32::from(slot.origin.x));
        let top = f64::from(f32::from(slot.origin.y));
        let width = f64::from(f32::from(slot.size.width));
        let height = f64::from(f32::from(slot.size.height));
        NSRect::new(
            NSPoint::new(x, view_height - (top + height)),
            NSSize::new(width, height),
        )
    }

    /// The panel's screen rect: PANEL_GAP below the slot's top edge (= the field's bottom).
    fn panel_rect_on_screen(&self, slot: Bounds<Pixels>) -> NSRect {
        let view_height = self.gpui_view.bounds().size.height;
        let slot_top = f64::from(f32::from(slot.origin.y));
        let x = f64::from(f32::from(slot.origin.x)) + PANEL_INSET;
        let panel_top_y = view_height - (slot_top + PANEL_GAP);
        let in_view = NSRect::new(NSPoint::new(x, panel_top_y - PANEL_SIZE.height), PANEL_SIZE);
        let in_window = self.gpui_view.convertRect_toView(in_view, None);
        self.window.convertRectToScreen(in_window)
    }

    fn focus_gpui_view(&self) -> bool {
        self.window.makeFirstResponder(Some(&self.gpui_view))
    }

    fn focus_page(&self) -> bool {
        let Some(page) = self.pages.first() else {
            return false;
        };
        let page: &NSResponder = page;
        self.window.makeFirstResponder(Some(page))
    }

    fn first_responder_is(&self, responder: &NSResponder) -> bool {
        self.window
            .firstResponder()
            .is_some_and(|current| std::ptr::eq(&*current, responder))
    }

    fn page_is_first_responder(&self) -> bool {
        self.first_responder_is(&self.pages[0])
    }

    fn gpui_is_first_responder(&self) -> bool {
        self.first_responder_is(&self.gpui_view)
    }

    fn first_responder_name(&self) -> String {
        match self.window.firstResponder() {
            Some(responder) => {
                let object: &AnyObject = &responder;
                object.class().name().to_string_lossy().into_owned()
            }
            None => "nil".into(),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// GPUI: a minimal text field (append + backspace) and the root view.
// ---------------------------------------------------------------------------------------------

struct UrlField {
    focus: FocusHandle,
    text: String,
    native: Rc<Native>,
}

impl UrlField {
    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        self.text.pop();
        cx.notify();
    }

    fn utf16_len(&self) -> usize {
        self.text.encode_utf16().count()
    }
}

impl Focusable for UrlField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EntityInputHandler for UrlField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units: Vec<u16> = self.text.encode_utf16().collect();
        let range = range.start.min(units.len())..range.end.min(units.len());
        *adjusted_range = Some(range.clone());
        Some(String::from_utf16_lossy(&units[range]))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.utf16_len();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.text.push_str(text);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.text.push_str(text);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for UrlField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let entity = cx.entity();
        let focus = self.focus.clone();
        let label = if self.text.is_empty() && !focused {
            "Search or enter address (⌘L)".to_string()
        } else if focused {
            format!("{}|", self.text)
        } else {
            self.text.clone()
        };
        div()
            .id("url-field")
            .key_context("UrlField")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::backspace))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    // GPUIView doesn't accept first responder on click, so a click here
                    // would leave the page holding the keyboard. Take it back explicitly.
                    if this.native.click_takes_first_responder.get() {
                        this.native.focus_gpui_view();
                    }
                    cx.notify();
                }),
            )
            .relative()
            .flex_none()
            .w_full()
            .h(px(FIELD_HEIGHT))
            .px_3()
            .flex()
            .items_center()
            .bg(rgb(0xf4f4f5))
            .border_2()
            .border_color(if focused {
                rgb(0x2563eb)
            } else {
                rgb(0xd4d4d8)
            })
            .text_sm()
            .text_color(if self.text.is_empty() && !focused {
                rgb(0x71717a)
            } else {
                rgb(0x18181b)
            })
            .child(label)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                    },
                )
                .absolute()
                .size_full(),
            )
    }
}

struct Host {
    field: Entity<UrlField>,
    /// GPUI focus stand-in for "the page has the keyboard". GPUI routes key bindings and
    /// menu actions along the focus path; with nothing focused it only reaches the root
    /// dispatch node, so Host's handlers would be skipped. Focusing the slot keeps them on
    /// the path while the WKWebView is first responder.
    page_focus: FocusHandle,
    native: Rc<Native>,
    log: Rc<RefCell<Vec<String>>>,
}

impl Host {
    fn focus_field(&mut self, _: &FocusField, window: &mut Window, cx: &mut Context<Self>) {
        self.log.borrow_mut().push("action:FocusField".into());
        let focus = self.field.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.native.focus_gpui_view();
        cx.notify();
    }

    fn focus_page(&mut self, _: &FocusPage, window: &mut Window, cx: &mut Context<Self>) {
        self.log.borrow_mut().push("action:FocusPage".into());
        window.focus(&self.page_focus, cx);
        self.native.focus_page();
        cx.notify();
    }
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let native = self.native.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xffffff))
            .on_action(cx.listener(Self::focus_field))
            .on_action(cx.listener(Self::focus_page))
            .child(self.field.clone())
            .child(
                // The page slot: an empty element; its bounds drive the web view frame.
                div()
                    .id("page-slot")
                    .key_context("PageSlot")
                    .track_focus(&self.page_focus)
                    .flex_1()
                    .w_full()
                    .child(
                        canvas(move |bounds, _, _| native.place(bounds), |_, _, _, _| {})
                            .size_full(),
                    ),
            )
    }
}

// ---------------------------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------------------------

struct Args {
    selftest: bool,
    views: usize,
    screenshot: Option<String>,
    shared_config: bool,
    distinct_sites: bool,
}

fn parse_args() -> Args {
    let mut args = Args {
        selftest: false,
        views: 1,
        screenshot: None,
        shared_config: false,
        distinct_sites: false,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--selftest" => args.selftest = true,
            "--shared-config" => args.shared_config = true,
            "--distinct-sites" => args.distinct_sites = true,
            "--views" => {
                args.views = iter
                    .next()
                    .and_then(|n| n.parse().ok())
                    .expect("--views takes a number");
            }
            "--screenshot" => {
                args.screenshot = Some(iter.next().expect("--screenshot takes a file path"));
            }
            other => panic!("unknown argument {other}"),
        }
    }
    assert!(
        args.views >= 1 || (!args.selftest && args.screenshot.is_none()),
        "--selftest and --screenshot need at least one view"
    );
    args
}

fn main() {
    let args = parse_args();
    application().run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("cmd-l", FocusField, None),
            KeyBinding::new("tab", FocusPage, Some("UrlField")),
            KeyBinding::new("backspace", Backspace, Some("UrlField")),
            KeyBinding::new("cmd-q", Quit, None),
        ]);
        cx.on_action(|_: &Quit, cx: &mut App| cx.quit());
        // GPUI turns each item's first key binding into the NSMenuItem key equivalent.
        cx.set_menus([
            Menu::new("Emblem P0").items([MenuItem::action("Quit", Quit)]),
            Menu::new("Navigate").items([MenuItem::action("Focus Field", FocusField)]),
        ]);

        let log: Rc<RefCell<Vec<String>>> = Rc::default();
        {
            let log = log.clone();
            cx.observe_keystrokes(move |event, _, _| {
                let action = event.action.as_ref().map(|a| a.name()).unwrap_or("-");
                log.borrow_mut().push(format!(
                    "gpui-keymap:{}->{}",
                    event.keystroke.unparse(gpui::OperatingSystem::Mac),
                    action
                ));
            })
            .detach();
        }

        let bounds = Bounds::centered(None, size(px(1000.0), px(700.0)), cx);
        let views = args.views;
        let page_options = PageOptions {
            count: views,
            key_probe: args.selftest,
            shared_config: args.shared_config,
            distinct_sites: args.distinct_sites,
        };
        let host_log = log.clone();
        let handle: WindowHandle<Host> = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |window, cx| {
                    let native = Rc::new(Native::attach(window, page_options));
                    let field = cx.new(|cx| UrlField {
                        focus: cx.focus_handle(),
                        text: String::new(),
                        native: native.clone(),
                    });
                    cx.new(|cx| Host {
                        field,
                        page_focus: cx.focus_handle(),
                        native,
                        log: host_log,
                    })
                },
            )
            .expect("open window");

        // When the page takes first responder, move GPUI's focus to the page slot too. Deferred through a task
        // because becomeFirstResponder can fire while GPUI is mid-update (e.g. from FocusPage).
        {
            let async_cx = cx.to_async();
            let log = log.clone();
            ON_PAGE_FOCUS.with(|slot| {
                *slot.borrow_mut() = Some(Rc::new(move || {
                    log.borrow_mut().push("page:becomeFirstResponder".into());
                    async_cx
                        .spawn(async move |cx: &mut AsyncApp| {
                            handle
                                .update(cx, |host, window, cx| window.focus(&host.page_focus, cx))
                                .ok();
                        })
                        .detach();
                }));
            });
        }

        cx.activate(true);

        let native = handle
            .update(cx, |host, _, _| host.native.clone())
            .expect("window alive");
        let pid = std::process::id();
        println!(
            "p0-host pid={pid} window_number={} views={views} shared_config={} distinct_sites={}",
            native.window.windowNumber(),
            page_options.shared_config,
            page_options.distinct_sites
        );

        if let Some(path) = args.screenshot.clone() {
            let native = native.clone();
            cx.spawn(async move |cx: &mut AsyncApp| {
                let start = Instant::now();
                // SAFETY: reading a KVO property of a live WKWebView on the main thread.
                while unsafe { native.pages[0].isLoading() }
                    && start.elapsed() < Duration::from_secs(20)
                {
                    wait(cx, 100).await;
                }
                wait(cx, 1500).await;
                let code = match screenshot(&native, &path) {
                    Ok(()) => {
                        println!("screenshot written to {path}");
                        0
                    }
                    Err(err) => {
                        println!("screenshot failed: {err}");
                        1
                    }
                };
                std::process::exit(code);
            })
            .detach();
        }

        if args.selftest {
            cx.spawn(async move |cx: &mut AsyncApp| {
                let code = selftest(handle, native, log, cx).await;
                std::process::exit(code);
            })
            .detach();
        }
    });
}

/// Captures the window and the overlay panel above it (everything on screen at or below the
/// panel, inside the parent window's rect). The app's own windows need no Screen Recording
/// permission, unlike `screencapture`.
fn screenshot(native: &Native, path: &str) -> Result<(), String> {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSScreen};
    use objc2_core_graphics::{CGWindowImageOption, CGWindowListOption};
    use objc2_foundation::NSDictionary;

    let mtm = MainThreadMarker::new().unwrap();
    let primary_height = NSScreen::screens(mtm)
        .firstObject()
        .ok_or("no screen")?
        .frame()
        .size
        .height;
    let frame = native.window.frame();
    // CoreGraphics global coordinates have a top-left origin on the primary screen.
    let cg_rect = NSRect::new(
        NSPoint::new(
            frame.origin.x,
            primary_height - (frame.origin.y + frame.size.height),
        ),
        frame.size,
    );
    #[allow(deprecated)]
    let image = objc2_core_graphics::CGWindowListCreateImage(
        cg_rect,
        CGWindowListOption::OptionOnScreenBelowWindow | CGWindowListOption::OptionIncludingWindow,
        native.panel.windowNumber() as u32,
        CGWindowImageOption::Default,
    )
    .ok_or("CGWindowListCreateImage returned nil")?;
    let rep = NSBitmapImageRep::initWithCGImage(objc2::AnyThread::alloc(), &image);
    // SAFETY: PNG encoding of a valid bitmap rep with an empty properties dictionary.
    let data = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .ok_or("PNG encoding failed")?;
    if data.writeToFile_atomically(&NSString::from_str(path), true) {
        Ok(())
    } else {
        Err(format!("could not write {path}"))
    }
}

// ---------------------------------------------------------------------------------------------
// Selftest
// ---------------------------------------------------------------------------------------------

struct Report {
    passed: usize,
    failed: usize,
}

impl Report {
    fn check(&mut self, name: &str, ok: bool, detail: String) {
        if ok {
            self.passed += 1;
            println!("PASS  {name}  ({detail})");
        } else {
            self.failed += 1;
            println!("FAIL  {name}  ({detail})");
        }
    }
}

async fn wait(cx: &AsyncApp, ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

fn page_title(native: &Native) -> String {
    // SAFETY: reading a KVO property of a live WKWebView on the main thread.
    unsafe { native.pages[0].title() }
        .map(|t| t.to_string())
        .unwrap_or_default()
}

fn uptime() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

fn key_event(
    native: &Native,
    kind: NSEventType,
    chars: &str,
    flags: NSEventModifierFlags,
    key_code: u16,
) -> Retained<NSEvent> {
    let chars = NSString::from_str(chars);
    NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        kind,
        NSPoint::ZERO,
        flags,
        uptime(),
        native.window.windowNumber(),
        None,
        &chars,
        &chars,
        false,
        key_code,
    )
    .expect("key event")
}

/// keyDown + keyUp posted through `NSApp sendEvent:`, the same route a real key press takes.
fn press(native: &Native, chars: &str, flags: NSEventModifierFlags, key_code: u16) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    app.sendEvent(&key_event(
        native,
        NSEventType::KeyDown,
        chars,
        flags,
        key_code,
    ));
    app.sendEvent(&key_event(
        native,
        NSEventType::KeyUp,
        chars,
        flags,
        key_code,
    ));
}

/// Left click at a point in GPUIView coordinates, posted through `NSApp sendEvent:`.
fn click(native: &Native, in_view: NSPoint) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let in_window = native.gpui_view.convertPoint_toView(in_view, None);
    for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            in_window,
            NSEventModifierFlags::empty(),
            uptime(),
            native.window.windowNumber(),
            None,
            0,
            1,
            1.0,
        )
        .expect("mouse event");
        app.sendEvent(&event);
    }
}

fn rect_str(r: NSRect) -> String {
    format!(
        "x={} y={} w={} h={}",
        r.origin.x, r.origin.y, r.size.width, r.size.height
    )
}

fn rects_match(a: NSRect, b: NSRect) -> bool {
    let close = |x: f64, y: f64| (x - y).abs() < 0.5;
    close(a.origin.x, b.origin.x)
        && close(a.origin.y, b.origin.y)
        && close(a.size.width, b.size.width)
        && close(a.size.height, b.size.height)
}

async fn selftest(
    handle: WindowHandle<Host>,
    native: Rc<Native>,
    log: Rc<RefCell<Vec<String>>>,
    cx: &mut AsyncApp,
) -> i32 {
    let mut report = Report {
        passed: 0,
        failed: 0,
    };
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    let launched = Instant::now(); // the load started when the window was built

    // Make sure we're the active app with a key window: synthesized key events go to the key
    // window. A terminal-launched binary may not be activated automatically.
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    native.window.makeKeyAndOrderFront(None);
    wait(cx, 500).await;
    println!(
        "env: NSApp.isActive={} window.isKeyWindow={} firstResponder={}",
        app.isActive(),
        native.window.isKeyWindow(),
        native.first_responder_name()
    );

    let field_focused = |cx: &mut AsyncApp| {
        handle
            .update(cx, |host, window, cx| {
                host.field.read(cx).focus.is_focused(window)
            })
            .unwrap_or(false)
    };
    let field_text = |cx: &mut AsyncApp| {
        handle
            .update(cx, |host, _, cx| host.field.read(cx).text.clone())
            .unwrap_or_default()
    };

    // --- Step 2a: page loaded ----------------------------------------------------------------
    let start = Instant::now();
    let mut loaded = false;
    let mut url = String::new();
    let mut title = String::new();
    while start.elapsed() < Duration::from_secs(20) {
        // SAFETY: reading KVO properties of a live WKWebView on the main thread.
        let (loading, current) = unsafe {
            (
                native.pages[0].isLoading(),
                native.pages[0].URL().and_then(|u| u.absoluteString()),
            )
        };
        url = current.map(|s| s.to_string()).unwrap_or_default();
        title = page_title(&native);
        if !loading && url.contains("example.com") && title == "Example Domain" {
            loaded = true;
            break;
        }
        wait(cx, 100).await;
    }
    report.check(
        "page loaded",
        loaded,
        format!(
            "isLoading=false url={url} title={title:?}; {} ms after selftest start",
            launched.elapsed().as_millis()
        ),
    );

    // --- Step 2b: web view frame follows the slot after a window resize ---------------------
    let before = native.window.frame();
    let resized = NSRect::new(
        before.origin,
        NSSize::new(before.size.width + 240.0, before.size.height + 160.0),
    );
    native.window.setFrame_display(resized, true);
    wait(cx, 400).await;
    let view_bounds = native.gpui_view.bounds();
    let expected_page = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(
            view_bounds.size.width,
            view_bounds.size.height - f64::from(FIELD_HEIGHT),
        ),
    );
    let actual_page = native.pages[0].frame();
    let from_slot = native.slot.get().map(|slot| native.slot_rect_in_view(slot));
    report.check(
        "web view frame == slot bounds after resize",
        rects_match(actual_page, expected_page)
            && from_slot.is_some_and(|s| rects_match(s, actual_page))
            && view_bounds.size.width > before.size.width,
        format!(
            "window {}x{} -> {}x{}; gpui view {}x{}; web view {}; expected {}; slot {:?}",
            before.size.width,
            before.size.height,
            native.window.frame().size.width,
            native.window.frame().size.height,
            view_bounds.size.width,
            view_bounds.size.height,
            rect_str(actual_page),
            rect_str(expected_page),
            native.slot.get()
        ),
    );
    let hidden_ok = native
        .pages
        .iter()
        .skip(1)
        .all(|p| p.isHidden() && rects_match(p.frame(), actual_page));
    if native.pages.len() > 1 {
        report.check(
            "hidden web views placed too",
            hidden_ok,
            format!("{} hidden", native.pages.len() - 1),
        );
    }

    // --- Step 3: overlay panel follows resize and move --------------------------------------
    let content_top_left = |native: &Native| {
        let content = native.window.contentRectForFrameRect(native.window.frame());
        NSPoint::new(content.origin.x, content.origin.y + content.size.height)
    };
    let expected_panel = |native: &Native| {
        let tl = content_top_left(native);
        let top = tl.y - f64::from(FIELD_HEIGHT) - PANEL_GAP;
        NSRect::new(
            NSPoint::new(tl.x + PANEL_INSET, top - PANEL_SIZE.height),
            PANEL_SIZE,
        )
    };
    let panel_after_resize = native.panel.frame();
    report.check(
        "panel follows resize (stays 10 pt below field)",
        rects_match(panel_after_resize, expected_panel(&native)) && native.panel.isVisible(),
        format!(
            "panel {}; expected {}; visible={}",
            rect_str(panel_after_resize),
            rect_str(expected_panel(&native)),
            native.panel.isVisible()
        ),
    );

    let window_before = native.window.frame().origin;
    let panel_before = native.panel.frame().origin;
    let (dx, dy) = (120.0, -80.0);
    native
        .window
        .setFrameOrigin(NSPoint::new(window_before.x + dx, window_before.y + dy));
    wait(cx, 400).await;
    let window_after = native.window.frame().origin;
    let panel_after = native.panel.frame().origin;
    let moved_ok = (window_after.x - window_before.x - dx).abs() < 0.5
        && (window_after.y - window_before.y - dy).abs() < 0.5
        && (panel_after.x - panel_before.x - dx).abs() < 0.5
        && (panel_after.y - panel_before.y - dy).abs() < 0.5
        && rects_match(native.panel.frame(), expected_panel(&native));
    report.check(
        "panel follows programmatic setFrameOrigin: move",
        moved_ok,
        format!(
            "window moved ({:+},{:+}); panel moved ({:+},{:+})",
            window_after.x - window_before.x,
            window_after.y - window_before.y,
            panel_after.x - panel_before.x,
            panel_after.y - panel_before.y
        ),
    );

    // Also a move + resize at once via setFrame:display:.
    let f = native.window.frame();
    native.window.setFrame_display(
        NSRect::new(
            NSPoint::new(f.origin.x - 60.0, f.origin.y + 40.0),
            NSSize::new(f.size.width - 200.0, f.size.height - 120.0),
        ),
        true,
    );
    wait(cx, 400).await;
    report.check(
        "panel follows setFrame:display: move+resize",
        rects_match(native.panel.frame(), expected_panel(&native)),
        format!(
            "panel {}; expected {}",
            rect_str(native.panel.frame()),
            rect_str(expected_panel(&native))
        ),
    );

    // --- Step 4: ⌘L while the page is first responder ---------------------------------------
    let menu_item = app.mainMenu().and_then(|main| {
        main.itemArray().iter().find_map(|top| {
            top.submenu()?
                .itemArray()
                .iter()
                .find(|item| item.title().to_string() == "Focus Field")
        })
    });
    let (key_equiv, mask) = menu_item
        .as_ref()
        .map(|item| {
            (
                item.keyEquivalent().to_string(),
                item.keyEquivalentModifierMask(),
            )
        })
        .unwrap_or((String::new(), NSEventModifierFlags::empty()));
    report.check(
        "NSMenu item \"Focus Field\" has key equivalent ⌘L",
        key_equiv == "l" && mask == NSEventModifierFlags::Command,
        format!("keyEquivalent={key_equiv:?} mask={mask:?}"),
    );

    // 4a: full route. Page first responder, then ⌘L posted through NSApp sendEvent:.
    native.focus_page();
    wait(cx, 300).await;
    let page_had_it = native.page_is_first_responder() && !field_focused(cx);
    log.borrow_mut().clear();
    press(&native, "l", NSEventModifierFlags::Command, 37);
    wait(cx, 400).await;
    let routed = log.borrow().clone();
    let ok = page_had_it && field_focused(cx) && native.gpui_is_first_responder();
    report.check(
        "⌘L via NSApp sendEvent: (page first responder) focuses GPUI field",
        ok,
        format!(
            "before: page first responder={page_had_it}; after: field focused={} firstResponder={}; route={routed:?}; page title={:?}",
            field_focused(cx),
            native.first_responder_name(),
            page_title(&native)
        ),
    );

    // 4b: the NSMenu key equivalent on its own: page first responder, then
    // [NSApp.mainMenu performKeyEquivalent:] with the same ⌘L event.
    native.focus_page();
    wait(cx, 300).await;
    let page_had_it = native.page_is_first_responder() && !field_focused(cx);
    log.borrow_mut().clear();
    let event = key_event(
        &native,
        NSEventType::KeyDown,
        "l",
        NSEventModifierFlags::Command,
        37,
    );
    let handled = app
        .mainMenu()
        .map(|menu| menu.performKeyEquivalent(&event))
        .unwrap_or(false);
    wait(cx, 400).await;
    let routed = log.borrow().clone();
    let ok = page_had_it
        && handled
        && field_focused(cx)
        && native.gpui_is_first_responder()
        && !routed.iter().any(|r| r.starts_with("gpui-keymap"));
    report.check(
        "⌘L via NSMenu performKeyEquivalent: (page first responder) focuses GPUI field",
        ok,
        format!(
            "before: page first responder={page_had_it}; menu handled={handled}; field focused={} firstResponder={}; route={routed:?}",
            field_focused(cx),
            native.first_responder_name()
        ),
    );

    // Typing goes to the field now.
    let text_before = field_text(cx);
    press(&native, "a", NSEventModifierFlags::empty(), 0);
    press(&native, "b", NSEventModifierFlags::empty(), 11);
    wait(cx, 300).await;
    let text_after = field_text(cx);
    report.check(
        "typing after ⌘L goes to the GPUI field",
        text_after == format!("{text_before}ab"),
        format!("field text {text_before:?} -> {text_after:?}"),
    );

    // --- Step 4: focus back to the page -----------------------------------------------------
    // Tab from the field (make sure the field really has it first).
    let tab_from_field = field_focused(cx) && native.gpui_is_first_responder();
    press(&native, "\t", NSEventModifierFlags::empty(), 48);
    wait(cx, 300).await;
    let title_before = page_title(&native);
    // The Tab itself is consumed by GPUI (FocusPage), so the page must not see it.
    let tab_ok = tab_from_field
        && native.page_is_first_responder()
        && !field_focused(cx)
        && !title_before.starts_with("key:Tab");
    press(&native, "x", NSEventModifierFlags::empty(), 7);
    wait(cx, 600).await;
    let title_after = page_title(&native);
    let field_after = field_text(cx);
    report.check(
        "Tab moves focus to the page, and the page gets keys",
        tab_ok && title_after == "key:x::1" && field_after == text_after,
        format!(
            "field had focus before Tab={tab_from_field}; firstResponder={} field focused={}; page title {title_before:?} -> {title_after:?}; field text {field_after:?}",
            native.first_responder_name(),
            field_focused(cx)
        ),
    );

    // Click the field (synthesized mouse down/up on the field), then click the page.
    let view_h = native.gpui_view.bounds().size.height;
    let view_w = native.gpui_view.bounds().size.width;
    click(
        &native,
        NSPoint::new(200.0, view_h - f64::from(FIELD_HEIGHT) / 2.0),
    );
    wait(cx, 300).await;
    let click_field_ok = field_focused(cx) && native.gpui_is_first_responder();
    report.check(
        "click on the field focuses it (GPUI focus + first responder)",
        click_field_ok,
        format!(
            "field focused={} firstResponder={}",
            field_focused(cx),
            native.first_responder_name()
        ),
    );

    // Click well away from the overlay panel.
    click(&native, NSPoint::new(view_w - 150.0, 150.0));
    wait(cx, 400).await;
    let click_page_ok = native.page_is_first_responder() && !field_focused(cx);
    press(&native, "y", NSEventModifierFlags::empty(), 16);
    wait(cx, 600).await;
    let title_after_click = page_title(&native);
    report.check(
        "click on the page moves focus to it, and the page gets keys",
        click_page_ok && title_after_click == "key:y::2" && field_text(cx) == text_after,
        format!(
            "firstResponder={} field focused={}; page title {title_after_click:?}",
            native.first_responder_name(),
            field_focused(cx)
        ),
    );

    // A ⌘-key the app doesn't bind must still reach the page (pages own their shortcuts).
    log.borrow_mut().clear();
    press(&native, "b", NSEventModifierFlags::Command, 11);
    wait(cx, 600).await;
    let title_cmd_b = page_title(&native);
    report.check(
        "unbound ⌘B with the page focused reaches the page",
        title_cmd_b == "key:b:meta:3" && native.page_is_first_responder(),
        format!("page title {title_cmd_b:?}; route={:?}", log.borrow()),
    );

    // And ⌘L once more after a real (synthesized) click put the page in charge.
    log.borrow_mut().clear();
    press(&native, "l", NSEventModifierFlags::Command, 37);
    wait(cx, 400).await;
    report.check(
        "⌘L after clicking the page focuses the field again",
        field_focused(cx) && native.gpui_is_first_responder(),
        format!(
            "field focused={} firstResponder={}; route={:?}",
            field_focused(cx),
            native.first_responder_name(),
            log.borrow()
        ),
    );

    // --- Why the explicit makeFirstResponder(gpui_view) on a field click? ------------------
    // Put the page in charge with a click, switch the workaround off, click the field, and
    // record what AppKit does on its own. Then type `z` and see who gets it.
    click(&native, NSPoint::new(view_w - 150.0, 150.0));
    wait(cx, 400).await;
    let page_had_it = native.page_is_first_responder();
    native.click_takes_first_responder.set(false);
    let accepts = native.gpui_view.acceptsFirstResponder();
    click(
        &native,
        NSPoint::new(200.0, view_h - f64::from(FIELD_HEIGHT) / 2.0),
    );
    wait(cx, 400).await;
    let responder_after = native.first_responder_name();
    let page_kept_it = native.page_is_first_responder();
    let gpui_field_focused = field_focused(cx);
    let text_before_z = field_text(cx);
    press(&native, "z", NSEventModifierFlags::empty(), 6);
    wait(cx, 600).await;
    let title_z = page_title(&native);
    let text_z = field_text(cx);
    // `q` is the one key the probe script handles (preventDefault).
    press(&native, "q", NSEventModifierFlags::empty(), 12);
    wait(cx, 600).await;
    let title_q = page_title(&native);
    let text_q = field_text(cx);
    native.click_takes_first_responder.set(true);
    report.check(
        "without makeFirstResponder, a field click leaves the page first responder",
        page_had_it && page_kept_it && gpui_field_focused && title_z == "key:z::4",
        format!(
            "before: page first responder={page_had_it}; GPUIView acceptsFirstResponder={accepts}; after click: firstResponder={responder_after} GPUI field focused={gpui_field_focused}; typed z -> page title {title_z:?}"
        ),
    );
    report.check(
        "a key the page ignores bubbles on to GPUI; a key it handles does not",
        text_z == format!("{text_before_z}z") && title_q == "key:q::5" && text_q == text_z,
        format!(
            "z (page ignores): page title {title_z:?}, GPUI field {text_before_z:?} -> {text_z:?}; q (page preventDefault): page title {title_q:?}, GPUI field {text_z:?} -> {text_q:?}"
        ),
    );

    println!(
        "selftest: {} passed, {} failed",
        report.passed, report.failed
    );
    if report.failed == 0 { 0 } else { 1 }
}
