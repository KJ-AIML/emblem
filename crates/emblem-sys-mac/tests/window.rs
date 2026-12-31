//! WindowServer test: a real GPUI window with a page view placed by `HostView`, the container's
//! rounded corners, the traffic lights' visibility, the top tab strip's drag filler (laid out with
//! the app's flex numbers), the container's key swallowing, the focus helpers, the page-click
//! report, and an `Overlay` child window.
//!
//! AppKit must run on the main thread, and libtest runs `#[test]`s on worker threads, so this
//! target has `harness = false` and its own `main`. It behaves like an `#[ignore = "needs
//! WindowServer"]` test: `cargo test` lists it as ignored; `cargo test -p emblem-sys-mac --test
//! window -- --ignored` (or `--include-ignored`) runs it. It needs a logged-in GUI session.
//!
//! Without libtest there is no `cfg(test)`, so the crate's deny lints (no `unwrap`, `expect`,
//! `panic`) apply here too: checks are recorded and the exit code says whether all passed.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use emblem_primitives::SurfaceId;
use emblem_sys_mac::{
    CloseTabTarget, HostView, KeyAt, Overlay, close_tab_target_of, pressure, trampoline, window,
};
use gpui::{
    App, AppContext, AsyncApp, Bounds, Context, Div, FocusHandle, KeyBinding, KeyDownEvent,
    MouseButton, MouseMoveEvent, Pixels, Render, Window, WindowBounds, WindowHandle, WindowOptions,
    actions, canvas, div, point, prelude::*, px, rgb, size,
};
use gpui_platform::application;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType, NSPanel,
    NSResponder, NSView, NSWindow, NSWindowButton, NSWindowStyleMask,
};
use objc2_foundation::{
    NSKeyValueObservingOptions, NSObjectNSKeyValueObserverRegistration, NSPoint, NSProcessInfo,
    NSRect, NSSize, NSString,
};

const NAME: &str = "window_hosting_and_overlay";
const BAR: f32 = 40.0;
const PAGE: SurfaceId = SurfaceId(1);

actions!(window_test, [Ping]);

/// Key-downs the probe page saw.
static PROBE_KEYS: AtomicUsize = AtomicUsize::new(0);

/// Mouse-downs and mouse-ups the mouse probe page saw.
static PROBE_MOUSE: AtomicUsize = AtomicUsize::new(0);

define_class!(
    // SAFETY: NSView -> NSResponder -> NSObject; no ivars; two NSResponder overrides with their
    // exact signatures.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemTestMouseProbe"]
    struct MouseProbe;

    impl MouseProbe {
        // SAFETY: matches `- (void)mouseDown:(NSEvent *)event`. Like `WKWebView`, which hands a
        // mouse event to its page and never up the responder chain, it keeps the event.
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            trampoline::guard(|| {
                PROBE_MOUSE.fetch_add(1, Ordering::SeqCst);
            });
        }

        // SAFETY: matches `- (void)mouseUp:(NSEvent *)event`.
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            trampoline::guard(|| {
                PROBE_MOUSE.fetch_add(1, Ordering::SeqCst);
            });
        }
    }
);

impl MouseProbe {
    fn new_view(mtm: MainThreadMarker) -> Retained<NSView> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSView's designated initializer on a freshly allocated MouseProbe.
        let probe: Retained<MouseProbe> =
            unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        Retained::into_super(probe)
    }
}

define_class!(
    // SAFETY: NSView -> NSResponder -> NSObject; no ivars; two NSResponder overrides with their
    // exact signatures.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemTestKeyProbe"]
    struct KeyProbe;

    impl KeyProbe {
        // SAFETY: matches `- (BOOL)acceptsFirstResponder`.
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            trampoline::guard(|| true)
        }

        // SAFETY: matches `- (void)keyDown:(NSEvent *)event`.
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            trampoline::guard(|| {
                PROBE_KEYS.fetch_add(1, Ordering::SeqCst);
                // Like a page that ignores the key: hand it to the next responder.
                // SAFETY: forwarding the same selector and argument to NSView.
                let () = unsafe { msg_send![super(self), keyDown: event] };
            });
        }
    }
);

impl KeyProbe {
    fn new_view(mtm: MainThreadMarker) -> Retained<NSView> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSView's designated initializer on a freshly allocated KeyProbe.
        let probe: Retained<KeyProbe> =
            unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        Retained::into_super(probe)
    }
}

type Host = Rc<RefCell<Option<HostView>>>;

/// The main window: a 40 pt bar on top, the page slot below it.
struct Root {
    focus: FocusHandle,
    host: Host,
    /// The page the slot's canvas places on every frame (None: the slot places nothing).
    page: Option<Retained<NSView>>,
    keys: Vec<String>,
    pings: usize,
    /// Left mouse-ups GPUI delivered to the bar (where the app draws the agent approval sheet).
    bar_ups: Rc<Cell<usize>>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let host = self.host.clone();
        let page = self.page.clone();
        let bar_ups = self.bar_ups.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xffffff))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                this.keys.push(event.keystroke.key.clone());
            }))
            .on_action(cx.listener(|this, _: &Ping, _, _| this.pings += 1))
            .child(div().h(px(BAR)).w_full().bg(rgb(0xe4e4e7)).on_mouse_up(
                MouseButton::Left,
                move |_, _, _| {
                    bar_ups.set(bar_ups.get() + 1);
                },
            ))
            .child(
                div().flex_1().w_full().child(
                    canvas(
                        move |bounds, _, _| {
                            if let (Some(view), Ok(mut host)) =
                                (page.clone(), host.try_borrow_mut())
                                && let Some(host) = host.as_mut()
                            {
                                host.place(PAGE, view, bounds);
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                ),
            )
    }
}

/// The overlay's root view: solid red, counting its renders.
struct Painted {
    renders: Rc<Cell<usize>>,
    clicks: Rc<Cell<usize>>,
}

impl Render for Painted {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let clicks = self.clicks.clone();
        div()
            .size_full()
            .bg(rgb(0xff0000))
            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                clicks.set(clicks.get() + 1)
            })
    }
}

/// Where the strip's parts were laid out on the latest frame (window coordinates).
#[derive(Default)]
struct Laid {
    row: Option<Bounds<Pixels>>,
    tabs: Vec<Bounds<Pixels>>,
    plus: Option<Bounds<Pixels>>,
    filler: Option<Bounds<Pixels>>,
}

/// The top strip of the app (`apps/emblem` `ui::tab_row`, top mode) in a window of its own: the
/// lights' room (78 pt) before a row of `tabs` tabs (60 to 220 pt wide), the "+" (26 pt) and the
/// drag filler, with the row's 5 pt padding and 4 pt gaps. `tab_grow` and `filler_grow` are the
/// flex-grow factors: the app's are `TAB_GROW` 1000 and `FILLER_GROW` 1 (a unit test in the app pins
/// them: change them together). The test cannot lay out the app's own `tab_row` (apps/emblem is a
/// binary crate); it lays out the same numbers with the same GPUI and Taffy.
struct Strip {
    tabs: u16,
    tab_grow: f32,
    filler_grow: f32,
    laid: Rc<RefCell<Laid>>,
    /// Presses on the filler, and moves with the left button held after one (the drag logic of
    /// the app's `drag_area`, counting where the app calls `Window::start_window_move`).
    downs: Rc<Cell<usize>>,
    armed: Rc<Cell<bool>>,
    drags: Rc<Cell<usize>>,
}

/// `el` with a canvas over it that reports its bounds on every frame.
fn recorded(el: Div, report: impl Fn(Bounds<Pixels>) + 'static) -> Div {
    el.relative().child(
        canvas(move |bounds, _, _| report(bounds), |_, (), _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
    )
}

impl Render for Strip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        *self.laid.borrow_mut() = Laid::default();
        let tabs: Vec<Div> = (0..self.tabs)
            .map(|_| {
                let laid = self.laid.clone();
                let mut tab = recorded(
                    div()
                        .flex()
                        .flex_1()
                        .h(px(26.))
                        .min_w(px(60.))
                        .max_w(px(220.)),
                    move |b| laid.borrow_mut().tabs.push(b),
                );
                tab.style().flex_grow = Some(self.tab_grow);
                tab
            })
            .collect();
        let plus = {
            let laid = self.laid.clone();
            recorded(div().flex_none().size(px(26.)), move |b| {
                laid.borrow_mut().plus = Some(b);
            })
        };
        let filler = {
            let laid = self.laid.clone();
            let (downs, armed, drags, up) = (
                self.downs.clone(),
                self.armed.clone(),
                self.drags.clone(),
                self.armed.clone(),
            );
            let mut filler = recorded(div().h_full().min_w(px(0.)), move |b| {
                laid.borrow_mut().filler = Some(b);
            })
            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                downs.set(downs.get() + 1);
                armed.set(true);
            })
            .on_mouse_move({
                let armed = self.armed.clone();
                move |event: &MouseMoveEvent, _, _| {
                    if armed.get() && event.pressed_button == Some(MouseButton::Left) {
                        armed.set(false);
                        drags.set(drags.get() + 1);
                    }
                }
            })
            .on_mouse_up(MouseButton::Left, move |_, _, _| up.set(false));
            filler.style().flex_grow = Some(self.filler_grow);
            filler
        };
        let row_laid = self.laid.clone();
        div().size_full().bg(rgb(0xf2f2f4)).child(
            recorded(div().flex().flex_row().w_full().h(px(36.)), move |b| {
                row_laid.borrow_mut().row = Some(b);
            })
            .child(div().flex_none().w(px(78.)).h(px(36.)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(36.))
                    .gap(px(4.))
                    .p(px(5.))
                    .overflow_hidden()
                    .children(tabs)
                    .child(plus)
                    .child(filler),
            ),
        )
    }
}

#[derive(Default)]
struct Report {
    failed: usize,
    passed: usize,
    skipped: usize,
}

impl Report {
    /// A check that cannot be made on this run, with why: not a failure. Only for "who is the key
    /// window" questions when another app has the focus (the test cannot make this app active).
    fn skip(&mut self, name: &str, why: &str) {
        self.skipped += 1;
        println!("  SKIP  {name}  ({why})");
    }

    fn check(&mut self, name: &str, ok: bool, detail: String) {
        if ok {
            self.passed += 1;
            println!("  PASS  {name}  ({detail})");
        } else {
            self.failed += 1;
            println!("  FAIL  {name}  ({detail})");
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--list") {
        println!("{NAME}: test");
        return;
    }
    if !args
        .iter()
        .any(|a| a == "--ignored" || a == "--include-ignored")
    {
        println!("\nrunning 1 test\ntest {NAME} ... ignored, needs WindowServer\n");
        println!("test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out\n");
        return;
    }
    println!("\nrunning 1 test\ntest {NAME} (WindowServer)");
    application().run(|cx: &mut App| {
        cx.bind_keys([KeyBinding::new("cmd-k", Ping, None)]);
        let host: Host = Rc::default();
        let bounds = Bounds::centered(None, size(px(800.0), px(600.0)), cx);
        let built = host.clone();
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..WindowOptions::default()
            },
            move |window, cx| {
                match HostView::attach(window) {
                    Ok(view) => *built.borrow_mut() = Some(view),
                    Err(err) => println!("  FAIL  HostView::attach ({err})"),
                }
                let root = cx.new(|cx| Root {
                    focus: cx.focus_handle(),
                    host: built,
                    page: None,
                    keys: Vec::new(),
                    pings: 0,
                    bar_ups: Rc::default(),
                });
                let focus = root.read(cx).focus.clone();
                window.focus(&focus, cx);
                root
            },
        );
        let handle = match opened {
            Ok(handle) => handle,
            Err(err) => {
                println!("  FAIL  open the main window ({err})");
                std::process::exit(1);
            }
        };
        cx.activate(true);
        cx.spawn(async move |cx: &mut AsyncApp| {
            let report = run(handle, host, cx).await;
            let ok = report.failed == 0;
            println!(
                "test {NAME} ... {}\n\ntest result: {}. {} checks passed; {} failed; {} skipped\n",
                if ok { "ok" } else { "FAILED" },
                if ok { "ok" } else { "FAILED" },
                report.passed,
                report.failed,
                report.skipped
            );
            std::process::exit(i32::from(!ok));
        })
        .detach();
    });
}

/// Makes this app active and `window` its key window, trying for about a second (another app may
/// hold the focus: the machine is shared). False when it cannot: a check that needs the key window
/// is then skipped with a printed reason and never failed for it.
async fn make_key(cx: &mut AsyncApp, window: &NSWindow) -> bool {
    for _ in 0..10 {
        cx.update(|cx| cx.activate(true));
        window.makeKeyAndOrderFront(None);
        wait(cx, 100).await;
        if window.isKeyWindow() {
            return true;
        }
    }
    false
}

const NOT_ACTIVE: &str = "the app could not become active: another app has the focus";

async fn wait(cx: &AsyncApp, ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

fn uptime() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

fn rect_str(r: NSRect) -> String {
    format!(
        "x={} y={} w={} h={}",
        r.origin.x, r.origin.y, r.size.width, r.size.height
    )
}

fn close(a: NSRect, b: NSRect) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() < 0.5;
    near(a.origin.x, b.origin.x)
        && near(a.origin.y, b.origin.y)
        && near(a.size.width, b.size.width)
        && near(a.size.height, b.size.height)
}

/// keyDown + keyUp through `NSApp sendEvent:`, the route a real key press takes.
fn press(
    mtm: MainThreadMarker,
    window: &NSWindow,
    chars: &str,
    flags: NSEventModifierFlags,
    code: u16,
) {
    let app = NSApplication::sharedApplication(mtm);
    let text = NSString::from_str(chars);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind, NSPoint::ZERO, flags, uptime(), window.windowNumber(), None, &text, &text, false, code,
        );
        if let Some(event) = event {
            app.sendEvent(&event);
        }
    }
}

/// A left click at a point in GPUIView coordinates, through `NSApp sendEvent:`.
fn click(mtm: MainThreadMarker, gpui_view: &NSView, window: &NSWindow, at: NSPoint) {
    let app = NSApplication::sharedApplication(mtm);
    let in_window = gpui_view.convertPoint_toView(at, None);
    for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, in_window, NSEventModifierFlags::empty(), uptime(), window.windowNumber(), None, 0, 1, 1.0,
        );
        if let Some(event) = event {
            app.sendEvent(&event);
        }
    }
}

/// See the call in `run`: an agent's native click, sent straight to the page view at the bar's
/// position, never reaches GPUI's handler there; a real click there does.
async fn agent_input_checks(
    cx: &mut AsyncApp,
    mtm: MainThreadMarker,
    handle: &WindowHandle<Root>,
    host: &Host,
    gpui_view: &NSView,
    ns_window: &NSWindow,
    r: &mut Report,
) {
    let page = MouseProbe::new_view(mtm);
    let placed = handle
        .update(cx, |root, _, cx| {
            root.page = Some(page.clone());
            cx.notify();
        })
        .is_ok();
    wait(cx, 300).await;
    let bar_ups = || {
        handle
            .read_with(cx, |root, _| root.bar_ups.get())
            .unwrap_or(usize::MAX)
    };
    let in_page = host
        .borrow()
        .as_ref()
        .and_then(|h| h.container(PAGE))
        .is_some_and(|c| page.isDescendantOf(&c));
    let b = gpui_view.bounds();
    let in_bar = gpui_view.convertPoint_toView(
        NSPoint::new(b.size.width / 2.0, b.size.height - f64::from(BAR) / 2.0),
        None,
    );
    let before_gpui = bar_ups();
    let before_page = PROBE_MOUSE.load(Ordering::SeqCst);
    // The agent's route: events made for the window, sent to the page view itself.
    for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, in_bar, NSEventModifierFlags::empty(), uptime(), ns_window.windowNumber(), None, 0, 1, 1.0,
        );
        if let Some(event) = event {
            if kind == NSEventType::LeftMouseDown {
                page.mouseDown(&event);
            } else {
                page.mouseUp(&event);
            }
        }
    }
    wait(cx, 150).await;
    let agent_gpui = bar_ups().saturating_sub(before_gpui);
    let agent_page = PROBE_MOUSE
        .load(Ordering::SeqCst)
        .saturating_sub(before_page);
    r.check(
        "agent input: a click sent to the page view at the sheet's position never reaches GPUI",
        placed && in_page && agent_gpui == 0 && agent_page == 2,
        format!("placed {placed}, in page {in_page}, GPUI {agent_gpui}, page {agent_page}"),
    );
    // The person's route, at the same point: GPUI's handler runs.
    let before_gpui = bar_ups();
    click(
        mtm,
        gpui_view,
        ns_window,
        NSPoint::new(b.size.width / 2.0, b.size.height - f64::from(BAR) / 2.0),
    );
    wait(cx, 150).await;
    let real_gpui = bar_ups().saturating_sub(before_gpui);
    r.check(
        "agent input: the same click through NSApp sendEvent: reaches GPUI (the position is right)",
        real_gpui == 1,
        format!("GPUI {real_gpui}"),
    );
}

/// What `container`'s backing layer says about its corners: (cornerRadius, cornerCurve,
/// masksToBounds). `None` when the view has no layer.
fn corners_of(container: &NSView) -> Option<(f64, String, bool)> {
    // SAFETY: `layer` is NSView's property getter, called on a live NSView; it returns the
    // backing layer (autoreleased, retained here) or nil.
    let layer: Option<Retained<AnyObject>> = unsafe { msg_send![container, layer] };
    let layer = layer?;
    // SAFETY: the layer is a CALayer: `cornerRadius` answers a CGFloat, `cornerCurve` an NSString
    // (or nil), `masksToBounds` a BOOL.
    let (radius, curve, masks): (f64, Option<Retained<NSString>>, bool) = unsafe {
        (
            msg_send![&*layer, cornerRadius],
            msg_send![&*layer, cornerCurve],
            msg_send![&*layer, masksToBounds],
        )
    };
    Some((
        radius,
        curve.map(|c| c.to_string()).unwrap_or_default(),
        masks,
    ))
}

/// Mouse events of the given kinds at a point in GPUIView coordinates, through `NSApp sendEvent:`.
fn mouse(
    mtm: MainThreadMarker,
    gpui_view: &NSView,
    window: &NSWindow,
    kinds: &[NSEventType],
    at: NSPoint,
) {
    let app = NSApplication::sharedApplication(mtm);
    let in_window = gpui_view.convertPoint_toView(at, None);
    for kind in kinds {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            *kind, in_window, NSEventModifierFlags::empty(), uptime(), window.windowNumber(), None, 0, 1, 1.0,
        );
        if let Some(event) = event {
            app.sendEvent(&event);
        }
    }
}

fn class_name(object: &AnyObject) -> String {
    object.class().name().to_string_lossy().into_owned()
}

fn is_child_of(child: &NSWindow, parent: &NSWindow) -> bool {
    let has_parent = child
        .parentWindow()
        .is_some_and(|p| std::ptr::eq::<NSWindow>(&*p, parent));
    let listed = parent.childWindows().is_some_and(|children| {
        children
            .iter()
            .any(|c| std::ptr::eq::<NSWindow>(&*c, child))
    });
    has_parent && listed
}

/// The screen rect of `rect` (GPUI coordinates of the main window), computed from the window's
/// content rect, independently of the `convertRect` chain `Overlay` uses.
fn expected_screen(window: &NSWindow, rect: Bounds<Pixels>) -> NSRect {
    let content = window.contentRectForFrameRect(window.frame());
    let x = f64::from(f32::from(rect.origin.x));
    let y = f64::from(f32::from(rect.origin.y));
    let w = f64::from(f32::from(rect.size.width));
    let h = f64::from(f32::from(rect.size.height));
    NSRect::new(
        NSPoint::new(
            content.origin.x + x,
            content.origin.y + content.size.height - y - h,
        ),
        NSSize::new(w, h),
    )
}

/// H1: the top strip's empty tail has a width, so it can be hit (and move the window), once the
/// tabs are at their widest; the tabs share the row before it; and with the old numbers (tabs 1,
/// filler 0.0001) the same harness sees a 0 pt filler. A press and a drag on the filler reach it.
/// Not driven: `Window::start_window_move` itself (`performWindowDragWithEvent:` hands the pointer
/// to AppKit until the button goes up, which synthetic events cannot end) and the app's own
/// `tab_row`.
async fn strip_checks(cx: &mut AsyncApp, mtm: MainThreadMarker, r: &mut Report) {
    let laid: Rc<RefCell<Laid>> = Rc::default();
    let downs: Rc<Cell<usize>> = Rc::default();
    let armed: Rc<Cell<bool>> = Rc::default();
    let drags: Rc<Cell<usize>> = Rc::default();
    let host: Host = Rc::default();
    let opened = cx.update(|cx| {
        let bounds = Bounds::centered(None, size(px(1000.0), px(300.0)), cx);
        let (built_laid, built_downs, built_armed, built_drags, built_host) = (
            laid.clone(),
            downs.clone(),
            armed.clone(),
            drags.clone(),
            host.clone(),
        );
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // What the app asks for (`ui::layout::WINDOW_MIN_W` by `WINDOW_MIN_H`).
                window_min_size: Some(size(px(520.0), px(360.0))),
                ..WindowOptions::default()
            },
            move |window, cx| {
                if let Ok(view) = HostView::attach(window) {
                    *built_host.borrow_mut() = Some(view);
                }
                cx.new(|_| Strip {
                    tabs: 0,
                    tab_grow: 1000.0,
                    filler_grow: 1.0,
                    laid: built_laid,
                    downs: built_downs,
                    armed: built_armed,
                    drags: built_drags,
                })
            },
        )
    });
    let handle = match opened {
        Ok(handle) => handle,
        Err(err) => {
            r.check("strip: open a window", false, err.to_string());
            return;
        }
    };
    // GPUI lays a window out only while the system draws it, which another app that holds the
    // focus can stop: skip the strip's checks, with the reason, when this window cannot be made key.
    let strip_window: Option<Retained<NSWindow>> = host
        .borrow()
        .as_ref()
        .map(|h| Retained::from(h.ns_window()));
    if let Some(window) = &strip_window
        && !make_key(cx, window).await
    {
        r.skip("strip: the window and the filler are laid out", NOT_ACTIVE);
        let _gone = handle.update(cx, |_, window, _| window.remove_window());
        return;
    }
    wait(cx, 400).await;
    let set = |tabs: u16, tab_grow: f32, filler_grow: f32, cx: &mut AsyncApp| {
        handle
            .update(cx, |strip, _, cx| {
                strip.tabs = tabs;
                strip.tab_grow = tab_grow;
                strip.filler_grow = filler_grow;
                cx.notify();
            })
            .is_ok()
    };
    let width = |b: Bounds<Pixels>| f32::from(b.size.width);
    // What fits: the row's padding (5 pt each side) and the lights' room (78 pt) come off the
    // row; a tab is at most 220 pt, the "+" 26 pt, and there is a 4 pt gap between the parts.
    let content_of = |l: &Laid| l.row.map_or(0.0, width) - 78.0 - 10.0;

    for n in 1..=3_u16 {
        set(n, 1000.0, 1.0, cx);
        wait(cx, 300).await;
        let l = laid.borrow();
        let tabs: Vec<f32> = l.tabs.iter().map(|b| width(*b)).collect();
        let filler = l.filler.map_or(-1.0, width);
        let expected = content_of(&l) - 220.0 * f32::from(n) - 26.0 - 4.0 * f32::from(n + 1);
        r.check(
            &format!("strip: with {n} tab(s) at their widest the filler takes the rest"),
            tabs.len() == usize::from(n)
                && tabs.iter().all(|w| (w - 220.0).abs() < 0.5)
                && filler > 1.0
                && (filler - expected).abs() < 1.0,
            format!("tabs {tabs:?}, filler {filler}, expected {expected}"),
        );
    }

    set(4, 1000.0, 1.0, cx);
    wait(cx, 300).await;
    {
        let l = laid.borrow();
        let tabs: Vec<f32> = l.tabs.iter().map(|b| width(*b)).collect();
        let filler = l.filler.map_or(-1.0, width);
        r.check(
            "strip: when the tabs fill the row they share it and the filler takes nothing from them",
            tabs.len() == 4
                && tabs
                    .iter()
                    .all(|w| (w - tabs[0]).abs() < 0.5 && *w < 220.0 && *w > 200.0)
                && (0.0..1.0).contains(&filler),
            format!("tabs {tabs:?}, filler {filler}"),
        );
    }

    set(30, 1000.0, 1.0, cx);
    wait(cx, 300).await;
    {
        let l = laid.borrow();
        let tabs: Vec<f32> = l.tabs.iter().map(|b| width(*b)).collect();
        let filler = l.filler.map_or(-1.0, width);
        r.check(
            "strip: 30 tabs keep their narrowest, 60 pt, and the filler is empty",
            tabs.len() == 30 && tabs.iter().all(|w| (w - 60.0).abs() < 0.5) && filler < 1.0,
            format!(
                "first tabs {:?}, filler {filler}",
                &tabs[..tabs.len().min(3)]
            ),
        );
    }

    // The control: the numbers of the first version (tabs 1, filler 0.0001) in the same harness.
    set(2, 1.0, 0.0001, cx);
    wait(cx, 300).await;
    {
        let l = laid.borrow();
        let filler = l.filler.map_or(-1.0, width);
        r.check(
            "strip, control: with the old numbers (tabs 1, filler 0.0001) the filler is 0 pt wide",
            (0.0..1.0).contains(&filler),
            format!("filler {filler}"),
        );
    }

    // `window_min_size` reaches AppKit: the content minimum is what a user's resize obeys.
    let min = host
        .borrow()
        .as_ref()
        .map(|h| h.ns_window().contentMinSize());
    r.check(
        "window_min_size: the window's content minimum is 520 x 360 pt",
        min.is_some_and(|m| (m.width - 520.0).abs() < 0.5 && (m.height - 360.0).abs() < 0.5),
        format!("{min:?}"),
    );

    // A press, then a drag, on the filler reach it; on a tab they do not.
    set(2, 1000.0, 1.0, cx);
    wait(cx, 300).await;
    let natives = host.borrow().as_ref().map(|h| {
        let view: Retained<NSView> = Retained::from(h.gpui_view());
        let window: Retained<NSWindow> = Retained::from(h.ns_window());
        (view, window)
    });
    let spots = {
        let l = laid.borrow();
        l.filler.zip(l.tabs.first().copied())
    };
    if let (Some((gpui_view, ns_window)), Some((filler, tab))) = (natives, spots) {
        let view_h = gpui_view.bounds().size.height;
        let centre = |b: Bounds<Pixels>| {
            let c = b.center();
            NSPoint::new(
                f64::from(f32::from(c.x)),
                view_h - f64::from(f32::from(c.y)),
            )
        };
        let nudged = |p: NSPoint| NSPoint::new(p.x + 6.0, p.y);
        let (on_filler, on_tab) = (centre(filler), centre(tab));
        let drag_on = |at: NSPoint| {
            mouse(
                mtm,
                &gpui_view,
                &ns_window,
                &[NSEventType::LeftMouseDown],
                at,
            );
            mouse(
                mtm,
                &gpui_view,
                &ns_window,
                &[NSEventType::LeftMouseDragged],
                nudged(at),
            );
            mouse(
                mtm,
                &gpui_view,
                &ns_window,
                &[NSEventType::LeftMouseUp],
                nudged(at),
            );
        };
        drag_on(on_tab);
        wait(cx, 150).await;
        let (d0, m0) = (downs.get(), drags.get());
        r.check(
            "strip: a press and a drag on a tab do not reach the filler",
            d0 == 0 && m0 == 0,
            format!("presses {d0}, drags {m0}"),
        );
        drag_on(on_filler);
        wait(cx, 150).await;
        r.check(
            "strip: a press and a drag on the filler reach it, once (a drag starts the window move)",
            downs.get() == 1 && drags.get() == 1 && !armed.get(),
            format!(
                "presses {}, drags {}, armed {}",
                downs.get(),
                drags.get(),
                armed.get()
            ),
        );
    } else {
        r.check(
            "strip: the window and the filler are there",
            false,
            String::new(),
        );
    }
    let _closed = handle.update(cx, |_, window, _| window.remove_window());
    wait(cx, 200).await;
}

/// What a tab dragged out of its window asks of AppKit: a picture over every window that the mouse goes
/// through, and a window put where the mouse is.
async fn dragged_out_checks(
    cx: &mut AsyncApp,
    handle: &WindowHandle<Root>,
    host: &Host,
    ns_window: &NSWindow,
    r: &mut Report,
) {
    let opened = cx.update(|cx| {
        let host = host.borrow();
        Overlay::open(cx, host.as_ref()?, |_, cx| {
            cx.new(|_| Painted {
                renders: Rc::default(),
                clicks: Rc::default(),
            })
        })
        .ok()
    });
    let Some(ghost) = opened else {
        r.check("show_over_all: an overlay", false, String::new());
        return;
    };
    ghost.lets_the_mouse_through();
    let panel: Retained<NSWindow> = Retained::from(ghost.ns_window());
    // Outside the window, to the left of it.
    let rect = Bounds::new(point(px(-60.0), px(40.0)), size(px(50.0), px(30.0)));
    ghost.show_over_all(rect);
    wait(cx, 100).await;
    let expected = expected_screen(ns_window, rect);
    r.check(
        "show_over_all: on screen outside the window, above every window, tied to none",
        panel.isVisible()
            && panel.parentWindow().is_none()
            && panel.level() > ns_window.level()
            && panel.ignoresMouseEvents()
            && close(panel.frame(), expected),
        format!("level {}, {}", panel.level(), rect_str(panel.frame())),
    );
    ghost.hide();
    r.check(
        "hide: the picture is gone",
        !panel.isVisible(),
        String::new(),
    );
    cx.update(|cx| ghost.close(cx));

    let was = ns_window.frame();
    let placed = handle
        .update(cx, |_, window, _| window::Placed::of(window))
        .ok()
        .flatten();
    if let Some(placed) = &placed {
        placed.hold_at(window::mouse(), (30.0, 20.0));
    }
    wait(cx, 100).await;
    let pointer = window::pointer_in(ns_window);
    let now = ns_window.frame();
    r.check(
        "Placed::hold_at: the window is under the mouse, as large as it was",
        placed.is_some() && now.size == was.size && pointer.inside,
        format!("{pointer:?} in {}", rect_str(now)),
    );
    ns_window.setFrame_display(was, true);
}

async fn run(handle: WindowHandle<Root>, host: Host, cx: &mut AsyncApp) -> Report {
    let mut r = Report::default();
    let Some(mtm) = MainThreadMarker::new() else {
        r.check(
            "main thread",
            false,
            "the test task is off the main thread".into(),
        );
        return r;
    };
    let natives = host.borrow().as_ref().map(|h| {
        let view: Retained<NSView> = Retained::from(h.gpui_view());
        let window: Retained<NSWindow> = Retained::from(h.ns_window());
        (view, window)
    });
    let Some((gpui_view, ns_window)) = natives else {
        r.check("HostView::attach", false, "no host view".into());
        return r;
    };
    r.check(
        "HostView::attach",
        true,
        format!("view {}", class_name(&gpui_view)),
    );
    wait(cx, 300).await;

    // ---- Close Tab (⌘W): which window it closes (QA pass C: it closed the whole browser window) ----
    // The decision is made from the REAL window's class, which at run time is a KVO subclass of
    // `GPUIWindow` once anything observes the window: both forms must give the tab. The check
    // makes sure the KVO subclass is really there, so it cannot pass vacuously.
    let plain_class = class_name(&ns_window);
    r.check(
        "close tab: the GPUI window closes the tab",
        close_tab_target_of(&ns_window) == CloseTabTarget::Tab,
        format!("class {plain_class}"),
    );
    let observer = NSObject::new();
    let key_path = NSString::from_str("alphaValue");
    // SAFETY: on the main thread; `observer` is a plain NSObject that is removed below before it is
    // dropped, and "alphaValue" is not changed while it observes, so `observeValueForKeyPath:` (which
    // NSObject does not implement) is never sent.
    unsafe {
        ns_window.addObserver_forKeyPath_options_context(
            &observer,
            &key_path,
            NSKeyValueObservingOptions::New,
            std::ptr::null_mut(),
        );
    }
    let observed_class = class_name(&ns_window);
    r.check(
        "close tab: the observed GPUI window (KVO subclass) closes the tab",
        observed_class.starts_with("NSKVONotifying_")
            && close_tab_target_of(&ns_window) == CloseTabTarget::Tab,
        format!("class {observed_class}"),
    );
    // SAFETY: the observer added just above, with the same key path.
    unsafe { ns_window.removeObserver_forKeyPath(&observer, &key_path) };
    // A plain NSPanel (what the About panel is, `orderFrontStandardAboutPanel`) is the one window
    // Close Tab closes itself; a plain NSWindow is not.
    let about_like = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc::<NSPanel>(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(200.0, 100.0)),
        NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
        NSBackingStoreType::Buffered,
        false,
    );
    r.check(
        "close tab: a plain NSPanel is closed, not the tab",
        close_tab_target_of(&about_like) == CloseTabTarget::Panel,
        format!("class {}", class_name(&about_like)),
    );
    // SAFETY: as above, on the panel.
    unsafe {
        about_like.addObserver_forKeyPath_options_context(
            &observer,
            &key_path,
            NSKeyValueObservingOptions::New,
            std::ptr::null_mut(),
        );
    }
    r.check(
        "close tab: a plain NSPanel under KVO is still closed, not the tab",
        class_name(&about_like).starts_with("NSKVONotifying_")
            && close_tab_target_of(&about_like) == CloseTabTarget::Panel,
        format!("class {}", class_name(&about_like)),
    );
    // SAFETY: the observer added just above, with the same key path.
    unsafe { about_like.removeObserver_forKeyPath(&observer, &key_path) };

    // ---- place: the slot's canvas places the probe on every frame ----
    let probe = KeyProbe::new_view(mtm);
    // The radius is set before the first `place`: a container made later gets it.
    if let Some(h) = host.borrow_mut().as_mut() {
        h.set_corner_radius(10.0);
    }
    let set_page = |page: Option<Retained<NSView>>, cx: &mut AsyncApp| {
        handle
            .update(cx, |root, _, cx| {
                root.page = page;
                cx.notify();
            })
            .is_ok()
    };
    set_page(Some(probe.clone()), cx);
    wait(cx, 300).await;
    let view_bounds = gpui_view.bounds();
    let expected = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(
            view_bounds.size.width,
            view_bounds.size.height - f64::from(BAR),
        ),
    );
    let container = host.borrow().as_ref().and_then(|h| h.container(PAGE));
    match &container {
        Some(container) => {
            r.check(
                "place: container frame is the slot, flipped into GPUIView",
                close(container.frame(), expected),
                format!("{} vs {}", rect_str(container.frame()), rect_str(expected)),
            );
            r.check(
                "place: container is an EmblemPageContainer inside GPUIView",
                class_name(container) == "EmblemPageContainer"
                    && container.isDescendantOf(&gpui_view),
                class_name(container),
            );
            r.check(
                "place: page view fills its container",
                probe.isDescendantOf(container) && close(probe.frame(), container.bounds()),
                rect_str(probe.frame()),
            );
        }
        None => r.check("place", false, "no container for the surface".into()),
    }

    // ---- corner radius (P3c): the page is a rounded card ----
    if let Some(container) = &container {
        let corners = corners_of(container);
        r.check(
            "set_corner_radius: a container placed later has the radius, the continuous curve and a mask",
            corners
                .as_ref()
                .is_some_and(|(radius, curve, masks)| *radius == 10.0 && curve == "continuous" && *masks),
            format!("{corners:?}"),
        );
        let change = |radius: f64| {
            if let Some(h) = host.borrow_mut().as_mut() {
                h.set_corner_radius(radius);
            }
            corners_of(container)
        };
        let square = change(0.0);
        r.check(
            "set_corner_radius(0): the placed container is square, with no mask",
            square
                .as_ref()
                .is_some_and(|(radius, _, masks)| *radius == 0.0 && !*masks),
            format!("{square:?}"),
        );
        let again = change(7.5);
        r.check(
            "set_corner_radius: a container that is already placed follows a change",
            again
                .as_ref()
                .is_some_and(|(radius, _, masks)| *radius == 7.5 && *masks),
            format!("{again:?}"),
        );
        let odd = [f64::NAN, -3.0, f64::INFINITY].map(|bad| (bad, change(10.0), change(bad)));
        r.check(
            "set_corner_radius: NaN, a negative and infinity are taken as 0 (R5)",
            odd.iter().all(|(_, _, got)| {
                got.as_ref()
                    .is_some_and(|(radius, _, masks)| *radius == 0.0 && !*masks)
            }),
            format!("{odd:?}"),
        );
        // Back to the card's radius for the rest of the run.
        let kept = change(10.0);
        r.check(
            "set_corner_radius: the radius the host keeps is the one it was given last",
            host.borrow()
                .as_ref()
                .is_some_and(|h| h.corner_radius() == 10.0)
                && kept.is_some_and(|(radius, _, _)| radius == 10.0),
            String::new(),
        );
    }

    // ---- traffic lights and full screen (P3c): the window the test opened is titled ----
    let button_hidden = |which: NSWindowButton| {
        ns_window
            .standardWindowButton(which)
            .map(|button| button.isHidden())
    };
    let all_buttons = |hidden: bool| {
        [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ]
        .into_iter()
        .all(|which| button_hidden(which) == Some(hidden))
    };
    let button_frames = || {
        [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ]
        .map(|which| ns_window.standardWindowButton(which).map(|b| b.frame()))
    };
    let frames_before = button_frames();
    let shown_first = all_buttons(false);
    let hid = handle
        .update(cx, |_, window, _| {
            emblem_sys_mac::set_traffic_lights_hidden(window, true)
        })
        .is_ok_and(|result| result.is_ok());
    let hidden = all_buttons(true);
    let showed = handle
        .update(cx, |_, window, _| {
            emblem_sys_mac::set_traffic_lights_hidden(window, false)
        })
        .is_ok_and(|result| result.is_ok());
    let shown_again = all_buttons(false);
    r.check(
        "set_traffic_lights_hidden: close, minimise and zoom hide, and show again",
        shown_first && hid && hidden && showed && shown_again,
        format!("before {shown_first}, hidden {hidden}, after {shown_again}"),
    );
    // A fold then an unfold (and a repeated call: the window only calls on a change, but a second
    // call must not hurt) leaves the buttons where they were, hidden after the fold, shown after.
    let twice = |hide: bool, cx: &mut AsyncApp| {
        (0..2).all(|_| {
            handle
                .update(cx, |_, window, _| {
                    emblem_sys_mac::set_traffic_lights_hidden(window, hide)
                })
                .is_ok_and(|result| result.is_ok())
        })
    };
    let folded = twice(true, cx) && all_buttons(true);
    let unfolded = twice(false, cx) && all_buttons(false);
    let frames_after = button_frames();
    r.check(
        "set_traffic_lights_hidden: hidden after a fold, shown after an unfold, the buttons where they were",
        folded && unfolded && frames_before == frames_after && frames_before.iter().all(Option::is_some),
        format!("folded {folded}, unfolded {unfolded}, frames {frames_before:?} -> {frames_after:?}"),
    );
    // AppKit can show the buttons again by itself (leaving full screen): the next call that
    // says "hidden" hides them even though the last call already said so.
    let set_hidden = |hidden: bool, cx: &mut AsyncApp| {
        handle
            .update(cx, |_, window, _| {
                emblem_sys_mac::set_traffic_lights_hidden(window, hidden)
            })
            .is_ok_and(|result| result.is_ok())
    };
    let first = set_hidden(true, cx);
    if let Some(button) = ns_window.standardWindowButton(NSWindowButton::CloseButton) {
        button.setHidden(false);
    }
    let shown_by_appkit = button_hidden(NSWindowButton::CloseButton) == Some(false);
    let again = set_hidden(true, cx);
    let reapplied = all_buttons(true);
    set_hidden(false, cx);
    r.check(
        "set_traffic_lights_hidden: sets the state on every call (AppKit may show the buttons again)",
        first && shown_by_appkit && again && reapplied && all_buttons(false),
        format!("shown by AppKit {shown_by_appkit}, hidden again {reapplied}"),
    );
    let full = handle
        .update(cx, |_, window, _| emblem_sys_mac::is_full_screen(window))
        .ok();
    r.check(
        "is_full_screen: an ordinary window is not in full screen",
        full == Some(false)
            && !ns_window
                .styleMask()
                .contains(NSWindowStyleMask::FullScreen),
        format!("{full:?}"),
    );

    // Resize the window: the next frame re-places the container.
    let frame = ns_window.frame();
    ns_window.setFrame_display(
        NSRect::new(
            frame.origin,
            NSSize::new(frame.size.width + 200.0, frame.size.height + 100.0),
        ),
        true,
    );
    wait(cx, 400).await;
    if let Some(container) = &container {
        let b = gpui_view.bounds();
        let expected = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(b.size.width, b.size.height - f64::from(BAR)),
        );
        r.check(
            "place: after a resize the container follows the slot",
            close(container.frame(), expected) && close(probe.frame(), container.bounds()),
            format!("{} vs {}", rect_str(container.frame()), rect_str(expected)),
        );
    }

    // ---- focus and keys ----
    let focused = host.borrow().as_ref().is_some_and(|h| h.focus_page(PAGE));
    let has = host.borrow().as_ref().and_then(HostView::page_has_focus);
    r.check(
        "focus_page: page is first responder",
        focused && has == Some(PAGE),
        format!("{has:?}"),
    );
    // The guard (`key_guard`): with the page holding the keyboard GPUIView has no input context, so
    // GPUI does not run a plain arrow key through it before the page sees it (the box in the
    // page's text field).
    r.check(
        "key_guard: GPUIView has no input context while a page has the keyboard",
        gpui_view.inputContext().is_none(),
        format!("has a context: {}", gpui_view.inputContext().is_some()),
    );

    let keys_before = handle
        .update(cx, |root, _, _| root.keys.len())
        .unwrap_or(usize::MAX);
    let probe_before = PROBE_KEYS.load(Ordering::SeqCst);
    press(mtm, &ns_window, "z", NSEventModifierFlags::empty(), 6);
    wait(cx, 100).await;
    let keys_after = handle
        .update(cx, |root, _, _| root.keys.clone())
        .unwrap_or_default();
    r.check(
        "container: a key the page ignores reaches the page and not GPUI",
        PROBE_KEYS.load(Ordering::SeqCst) == probe_before + 1 && keys_after.len() == keys_before,
        format!(
            "probe keys +{}, GPUI keys {keys_after:?}",
            PROBE_KEYS.load(Ordering::SeqCst) - probe_before
        ),
    );

    let pings = handle
        .update(cx, |root, _, _| root.pings)
        .unwrap_or(usize::MAX);
    press(mtm, &ns_window, "k", NSEventModifierFlags::Command, 40);
    wait(cx, 100).await;
    let pings_after = handle.update(cx, |root, _, _| root.pings).unwrap_or(0);
    r.check(
        "container: a GPUI cmd shortcut still fires while the page is first responder",
        pings_after == pings + 1,
        format!("pings {pings} -> {pings_after}"),
    );

    let control = KeyProbe::new_view(mtm);
    gpui_view.addSubview(&control);
    let control_ok = ns_window.makeFirstResponder(Some(&control));
    let before = handle.update(cx, |root, _, _| root.keys.len()).unwrap_or(0);
    press(mtm, &ns_window, "y", NSEventModifierFlags::empty(), 16);
    wait(cx, 100).await;
    let leaked = handle.update(cx, |root, _, _| root.keys.len()).unwrap_or(0) > before;
    control.removeFromSuperview();
    r.check(
        "control: without a container the ignored key does reach GPUI (P0 finding 5)",
        control_ok && leaked,
        format!("leaked={leaked}"),
    );

    let gpui_focused = host.borrow().as_ref().is_some_and(HostView::focus_gpui);
    let has = host.borrow().as_ref().and_then(HostView::page_has_focus);
    let before = handle.update(cx, |root, _, _| root.keys.len()).unwrap_or(0);
    press(mtm, &ns_window, "a", NSEventModifierFlags::empty(), 0);
    wait(cx, 100).await;
    let keys = handle
        .update(cx, |root, _, _| root.keys.clone())
        .unwrap_or_default();
    r.check(
        "focus_gpui: GPUIView is first responder and keys reach GPUI",
        gpui_focused
            && has.is_none()
            && keys.len() == before + 1
            && keys.last().is_some_and(|k| k == "a"),
        format!("page_has_focus {has:?}, keys {keys:?}"),
    );

    r.check(
        "key_guard: GPUIView has its input context back when GPUI has the keyboard",
        gpui_view.inputContext().is_some(),
        "no input context".to_owned(),
    );

    // ---- on_page_click ----
    let clicked: Rc<RefCell<Vec<SurfaceId>>> = Rc::default();
    {
        let clicked = clicked.clone();
        if let Some(h) = host.borrow_mut().as_mut() {
            h.on_page_click(move |surface| clicked.borrow_mut().push(surface));
        }
    }
    let b = gpui_view.bounds();
    let in_page = NSPoint::new(b.size.width / 2.0, (b.size.height - f64::from(BAR)) / 2.0);
    let in_bar = NSPoint::new(b.size.width / 2.0, b.size.height - f64::from(BAR) / 2.0);
    click(mtm, &gpui_view, &ns_window, in_page);
    click(mtm, &gpui_view, &ns_window, in_bar);
    wait(cx, 100).await;
    r.check(
        "on_page_click: a click on the page reports it, a click on the bar does not",
        *clicked.borrow() == vec![PAGE],
        format!("{:?}", clicked.borrow()),
    );

    // ---- on_key_down ----
    // GPUI has the keyboard: the key is the window's own. Stopped, it reaches nothing (how an agent's
    // key that WebKit hands back is kept from the person's page). With a page: that page's.
    let seen: Rc<RefCell<Vec<KeyAt>>> = Rc::default();
    let pass = Rc::new(Cell::new(true));
    {
        let (seen, pass) = (seen.clone(), pass.clone());
        if let Some(h) = host.borrow_mut().as_mut() {
            h.on_key_down(move |key| {
                seen.borrow_mut().push(key.at);
                pass.get()
            });
        }
    }
    let typed = |cx: &mut AsyncApp| handle.update(cx, |root, _, _| root.keys.len()).unwrap_or(0);
    // The click above gave the page the keyboard.
    let on_gpui = host.borrow().as_ref().is_some_and(HostView::focus_gpui);
    let start = typed(cx);
    press(mtm, &ns_window, "b", NSEventModifierFlags::empty(), 11);
    wait(cx, 100).await;
    let passed = typed(cx);
    pass.set(false);
    press(mtm, &ns_window, "c", NSEventModifierFlags::empty(), 8);
    wait(cx, 100).await;
    let stopped = typed(cx);
    pass.set(true);
    let on_page = host.borrow().as_ref().is_some_and(|h| h.focus_page(PAGE));
    press(mtm, &ns_window, "d", NSEventModifierFlags::empty(), 2);
    wait(cx, 100).await;
    r.check(
        "on_key_down: says whose key it is, and a key it stops reaches nothing",
        *seen.borrow() == vec![KeyAt::Chrome, KeyAt::Chrome, KeyAt::Page(PAGE)]
            && passed == start + 1
            && stopped == passed
            && on_gpui
            && on_page,
        format!("{:?}, keys {start} {passed} {stopped}", seen.borrow()),
    );
    let _back = host.borrow().as_ref().is_some_and(HostView::focus_gpui);

    // ---- agent input never reaches Emblem's own UI (ADR-010 decision 3) ----
    // `emblem_web_wk::agent_input` delivers an agent's click as `mouseDown:`/`mouseUp:` called on
    // the page's `WKWebView` itself. Aimed at the bar (where the app draws the approval sheet's
    // buttons, above the page), such a click reaches the page view only, never GPUI's handler;
    // the same click through `NSApp sendEvent:` (the route real input takes) does reach it, so the
    // position is right and the check cannot pass vacuously.
    agent_input_checks(cx, mtm, &handle, &host, &gpui_view, &ns_window, &mut r).await;
    set_page(Some(probe.clone()), cx);
    wait(cx, 100).await;

    // ---- hide and remove ----
    set_page(None, cx);
    wait(cx, 100).await;
    if let Some(h) = host.borrow_mut().as_mut() {
        h.hide(PAGE);
    }
    clicked.borrow_mut().clear();
    click(mtm, &gpui_view, &ns_window, in_page);
    r.check(
        "hide: container hidden, clicks on its area not reported",
        container.as_ref().is_some_and(|c| c.isHidden()) && clicked.borrow().is_empty(),
        format!("{:?}", clicked.borrow()),
    );
    if let Some(h) = host.borrow_mut().as_mut() {
        h.remove(PAGE);
    }
    let surfaces = host
        .borrow()
        .as_ref()
        .map(HostView::surfaces)
        .unwrap_or_default();
    r.check(
        "remove: container and page view are out of the window",
        surfaces.is_empty()
            && !probe.isDescendantOf(&gpui_view)
            && container
                .as_ref()
                .is_some_and(|c| !c.isDescendantOf(&gpui_view)),
        format!("surfaces {surfaces:?}"),
    );

    // ---- I1: a page the web engine dropped is not kept alive by the host ----
    // The web engine takes a destroyed view out of its container and drops it (web-wk
    // `View::detach`); the host must not hold it alive until the next paint, which never comes
    // while the window is hidden. `prune` (run from the browser's observer, outside paint) then
    // drops the empty container.
    let dropped_page = SurfaceId(3);
    let (weak, container) = {
        let page = KeyProbe::new_view(mtm);
        let weak = objc2::rc::Weak::from_retained(&page);
        let bounds = Bounds::new(point(px(0.0), px(BAR)), size(px(200.0), px(200.0)));
        let container = host.borrow_mut().as_mut().and_then(|h| {
            h.place(dropped_page, page.clone(), bounds);
            h.container(dropped_page)
        });
        // What web-wk does on DestroyView: out of the window, then its last reference goes.
        page.removeFromSuperview();
        drop(page);
        (weak, container)
    };
    wait(cx, 100).await;
    let placed = host
        .borrow()
        .as_ref()
        .map(HostView::surfaces)
        .unwrap_or_default();
    r.check(
        "weak page: a view the web engine dropped is dead before any prune or paint",
        weak.load().is_none() && placed == [dropped_page],
        format!("alive {}, surfaces {placed:?}", weak.load().is_some()),
    );
    if let Some(h) = host.borrow_mut().as_mut() {
        h.prune(&std::collections::BTreeSet::new());
    }
    let placed = host
        .borrow()
        .as_ref()
        .map(HostView::surfaces)
        .unwrap_or_default();
    r.check(
        "prune: a surface not live loses its container",
        placed.is_empty()
            && container
                .as_ref()
                .is_some_and(|c| !c.isDescendantOf(&gpui_view)),
        format!("surfaces {placed:?}"),
    );
    // prune with the page still alive: it leaves its container, and the host's reference goes.
    let pruned_page = SurfaceId(4);
    let kept_page = SurfaceId(5);
    let (weak, gone, in_container, kept) = {
        let page = KeyProbe::new_view(mtm);
        let other = KeyProbe::new_view(mtm);
        let weak = objc2::rc::Weak::from_retained(&page);
        let bounds = Bounds::new(point(px(0.0), px(BAR)), size(px(200.0), px(200.0)));
        let gone = host.borrow_mut().as_mut().is_some_and(|h| {
            h.place(pruned_page, page.clone(), bounds);
            h.place(kept_page, other.clone(), bounds);
            h.prune(&std::collections::BTreeSet::from([kept_page]));
            h.container(pruned_page).is_none()
        });
        let in_container = page.isDescendantOf(&gpui_view);
        drop(page);
        (weak, gone, in_container, other)
    };
    wait(cx, 100).await;
    let placed = host
        .borrow()
        .as_ref()
        .map(HostView::surfaces)
        .unwrap_or_default();
    r.check(
        "prune: a pruned page leaves its container and is dropped; a live one stays",
        gone && !in_container
            && weak.load().is_none()
            && placed == [kept_page]
            && kept.isDescendantOf(&gpui_view),
        format!(
            "container gone {gone}, page in the window {in_container}, alive {}, surfaces {placed:?}",
            weak.load().is_some()
        ),
    );
    if let Some(h) = host.borrow_mut().as_mut() {
        h.remove(kept_page);
    }

    // ---- #29: a tab that moved to another window ----
    // The other window places the page while this one still has its container: letting go of it here
    // must not pull the page out of the window it is in now. A second `HostView` stands in for the
    // other window.
    let moved_page = SurfaceId(6);
    let second = handle
        .update(cx, |_, window, _| HostView::attach(window).ok())
        .ok()
        .flatten();
    let (placed, still_there, let_go) = match second {
        Some(mut second) => {
            let page = KeyProbe::new_view(mtm);
            let bounds = Bounds::new(point(px(0.0), px(BAR)), size(px(200.0), px(200.0)));
            if let Some(h) = host.borrow_mut().as_mut() {
                h.place(moved_page, page.clone(), bounds);
            }
            second.place(moved_page, page.clone(), bounds);
            let there = second.container(moved_page);
            let inside = |page: &NSView| there.as_ref().is_some_and(|c| page.isDescendantOf(c));
            let placed = inside(&page);
            if let Some(h) = host.borrow_mut().as_mut() {
                h.prune(&std::collections::BTreeSet::new());
            }
            let still_there = inside(&page);
            second.remove(moved_page);
            (placed, still_there, !page.isDescendantOf(&gpui_view))
        }
        None => (false, false, false),
    };
    r.check(
        "moved tab: the window it left does not pull its page out of the new one",
        placed && still_there && let_go,
        format!("placed {placed}, still there {still_there}, let go at the end {let_go}"),
    );

    // ---- element fullscreen: WebKit moves the page view into a window of its own ----
    // A video's full-screen button makes `WKFullScreenWindowController` take the web view out of its
    // container and put it in a full-screen window (a Space of its own). The slot places the page
    // again on every GPUI frame: if that put the view back in the container, the page would stay
    // in the window and the full-screen window would stay black (the owner's report, 2026-12-02).
    let fs_surface = SurfaceId(6);
    let fs_page = KeyProbe::new_view(mtm);
    let fs_bounds = Bounds::new(point(px(0.0), px(BAR)), size(px(200.0), px(200.0)));
    // Any other window will do for WebKit's (a panel: its initialiser is the safe one here).
    let fs_window = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc::<NSPanel>(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(300.0, 300.0)),
        NSWindowStyleMask::Borderless,
        NSBackingStoreType::Buffered,
        false,
    );
    let fs_ns: &NSWindow = &fs_window;
    let fs_container = host.borrow_mut().as_mut().and_then(|h| {
        h.place(fs_surface, fs_page.clone(), fs_bounds);
        h.container(fs_surface)
    });
    // WebKit: the view leaves the container for the full-screen window's content view.
    if let Some(content) = fs_window.contentView() {
        content.addSubview(&fs_page);
    }
    for _ in 0..3 {
        if let Some(h) = host.borrow_mut().as_mut() {
            h.place(fs_surface, fs_page.clone(), fs_bounds);
        }
    }
    let in_fs_window = fs_page.window().is_some_and(|w| std::ptr::eq(&*w, fs_ns));
    let in_container = fs_container
        .as_ref()
        .is_some_and(|c| fs_page.isDescendantOf(c));
    r.check(
        "element fullscreen: place leaves a view that WebKit put in its own window there",
        in_fs_window && !in_container,
        format!("in the full-screen window {in_fs_window}, back in the container {in_container}"),
    );
    // WebKit's exit puts the view back in the container; place then fits it to the slot again.
    if let Some(c) = &fs_container {
        c.addSubview(&fs_page);
    }
    fs_page.setFrame(NSRect::new(NSPoint::new(1.0, 2.0), NSSize::new(30.0, 40.0)));
    if let Some(h) = host.borrow_mut().as_mut() {
        h.place(fs_surface, fs_page.clone(), fs_bounds);
    }
    let fits = fs_container.as_ref().is_some_and(|c| {
        fs_page.isDescendantOf(c)
            && fs_page.window().is_some_and(|w| !std::ptr::eq(&*w, fs_ns))
            && fs_page.frame() == c.bounds()
    });
    r.check(
        "element fullscreen: after the exit the view is in its container and fills it again",
        fits,
        format!("{:?}", fs_page.frame()),
    );
    if let Some(h) = host.borrow_mut().as_mut() {
        h.remove(fs_surface);
    }

    // ---- split view (#28): two pages side by side, each in its own container ----
    // The page slot places both pages of a pair (one reconcile) with an 8 pt gap between them. No
    // change to `HostView`: one container per surface, the click report hit-tests the visible
    // containers, and hiding one leaves the other placed.
    let (split_left, split_right) = (SurfaceId(7), SurfaceId(8));
    let (left_page, right_page) = (KeyProbe::new_view(mtm), KeyProbe::new_view(mtm));
    let pane_h = 300.0_f32;
    let left_bounds = Bounds::new(point(px(0.0), px(BAR)), size(px(396.0), px(pane_h)));
    let right_bounds = Bounds::new(point(px(404.0), px(BAR)), size(px(396.0), px(pane_h)));
    let (left_box, right_box) = {
        let mut host = host.borrow_mut();
        match host.as_mut() {
            Some(h) => {
                h.place(split_left, left_page.clone(), left_bounds);
                h.place(split_right, right_page.clone(), right_bounds);
                (h.container(split_left), h.container(split_right))
            }
            None => (None, None),
        }
    };
    let shown = |c: &Option<Retained<NSView>>| c.as_ref().is_some_and(|c| !c.isHidden());
    let both_in = left_page.isDescendantOf(&gpui_view) && right_page.isDescendantOf(&gpui_view);
    r.check(
        "split: two pages placed side by side are two visible containers",
        shown(&left_box) && shown(&right_box) && both_in,
        format!(
            "left shown {}, right shown {}, both in the window {both_in}",
            shown(&left_box),
            shown(&right_box)
        ),
    );
    // Points in GPUIView coordinates (not flipped: y from the bottom), at the middle of each pane
    // and of the gap.
    let b = gpui_view.bounds();
    let mid_y = b.size.height - f64::from(BAR) - f64::from(pane_h) / 2.0;
    let in_left = NSPoint::new(198.0, mid_y);
    let in_right = NSPoint::new(602.0, mid_y);
    let in_gap = NSPoint::new(400.0, mid_y);
    clicked.borrow_mut().clear();
    click(mtm, &gpui_view, &ns_window, in_left);
    click(mtm, &gpui_view, &ns_window, in_right);
    click(mtm, &gpui_view, &ns_window, in_gap);
    wait(cx, 100).await;
    r.check(
        "split: a click in each page reports its own surface; the gap between them reports none",
        *clicked.borrow() == vec![split_left, split_right],
        format!("{:?}", clicked.borrow()),
    );
    // Leaving the pair hides one page (here the right): the other stays placed and visible, and a
    // click on the hidden one's area is not reported.
    if let Some(h) = host.borrow_mut().as_mut() {
        h.hide(split_right);
        h.place(split_left, left_page.clone(), left_bounds);
    }
    clicked.borrow_mut().clear();
    click(mtm, &gpui_view, &ns_window, in_right);
    click(mtm, &gpui_view, &ns_window, in_left);
    wait(cx, 100).await;
    // The left pane flipped into GPUIView: x 0, its bottom `h - BAR - pane_h` from the view's.
    let left_expected = NSRect::new(
        NSPoint::new(0.0, b.size.height - f64::from(BAR) - f64::from(pane_h)),
        NSSize::new(396.0, f64::from(pane_h)),
    );
    let left_frame_ok = left_box
        .as_ref()
        .is_some_and(|c| close(c.frame(), left_expected));
    r.check(
        "split: hiding one page leaves the other placed, visible and clickable",
        shown(&left_box)
            && !shown(&right_box)
            && left_frame_ok
            && *clicked.borrow() == vec![split_left],
        format!(
            "left shown {}, right shown {}, left frame ok {left_frame_ok}, clicks {:?}",
            shown(&left_box),
            shown(&right_box),
            clicked.borrow()
        ),
    );
    if let Some(h) = host.borrow_mut().as_mut() {
        h.remove(split_left);
        h.remove(split_right);
    }

    // ---- overlay ----
    let renders: Rc<Cell<usize>> = Rc::default();
    let clicks: Rc<Cell<usize>> = Rc::default();
    let built = renders.clone();
    let built_clicks = clicks.clone();
    let opened = cx.update(|cx| {
        let host = host.borrow();
        let Some(parent) = host.as_ref() else {
            return Err("no host".to_owned());
        };
        Overlay::open(cx, parent, move |_, cx| {
            cx.new(|_| Painted {
                renders: built,
                clicks: built_clicks,
            })
        })
        .map_err(|e| e.to_string())
    });
    let overlay = match opened {
        Ok(overlay) => overlay,
        Err(err) => {
            r.check("Overlay::open", false, err);
            return r;
        }
    };
    let panel: Retained<NSWindow> = Retained::from(overlay.ns_window());
    r.check(
        "Overlay::open: hidden, borderless, not yet a child, at the main window's level",
        !panel.isVisible()
            && panel.parentWindow().is_none()
            && !panel.styleMask().contains(NSWindowStyleMask::Titled)
            && panel.level() == ns_window.level(),
        format!(
            "class {}, style {:?}, level {}",
            class_name(&panel),
            panel.styleMask(),
            panel.level()
        ),
    );

    let rect = Bounds::new(point(px(20.0), px(60.0)), size(px(200.0), px(100.0)));
    overlay.show_at(rect);
    wait(cx, 300).await;
    let expected = expected_screen(&ns_window, rect);
    r.check(
        "show_at: overlay NSWindow is a child of the main window",
        is_child_of(&panel, &ns_window) && panel.isVisible() && overlay.is_shown(),
        format!("visible {}", panel.isVisible()),
    );
    r.check(
        "show_at: overlay has the expected screen frame",
        close(panel.frame(), expected),
        format!("{} vs {}", rect_str(panel.frame()), rect_str(expected)),
    );
    let gpui_bounds = overlay
        .handle()
        .update(cx, |_, window, _| window.bounds())
        .ok();
    r.check(
        "show_at: GPUI sees the overlay's new size",
        gpui_bounds.is_some_and(|b| b.size == rect.size),
        format!("{gpui_bounds:?}"),
    );
    let first = renders.get();
    let _notified = overlay.handle().update(cx, |_, _, cx| cx.notify());
    wait(cx, 300).await;
    r.check(
        "overlay: GPUI renders the overlay's view, and again after notify while shown",
        first > 0 && renders.get() > first,
        format!("renders {first} -> {}", renders.get()),
    );
    if make_key(cx, &ns_window).await {
        r.check(
            "overlay: the main window stays key",
            ns_window.isKeyWindow() && !panel.isKeyWindow(),
            format!(
                "main key {}, overlay key {}",
                ns_window.isKeyWindow(),
                panel.isKeyWindow()
            ),
        );
    } else {
        r.skip("overlay: the main window stays key", NOT_ACTIVE);
    }
    let app = NSApplication::sharedApplication(mtm);
    let main_was_key = make_key(cx, &ns_window).await;
    let centre = NSPoint::new(
        panel.frame().size.width / 2.0,
        panel.frame().size.height / 2.0,
    );
    for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, centre, NSEventModifierFlags::empty(), uptime(), panel.windowNumber(), None, 0, 1, 1.0,
        );
        if let Some(event) = event {
            app.sendEvent(&event);
        }
    }
    wait(cx, 100).await;
    r.check(
        "overlay: a click in the overlay reaches its GPUI view",
        clicks.get() == 1,
        format!("clicks {}", clicks.get()),
    );
    if main_was_key {
        r.check(
            "overlay: a click in the overlay leaves the main window key",
            ns_window.isKeyWindow() && !panel.isKeyWindow(),
            format!(
                "main key {}, overlay key {}",
                ns_window.isKeyWindow(),
                panel.isKeyWindow()
            ),
        );
    } else {
        r.skip(
            "overlay: a click in the overlay leaves the main window key",
            NOT_ACTIVE,
        );
    }

    // The overlay can take the keyboard (the folded sidebar's peek has a text field in it), and
    // gives it back. Both need this app to be the active one.
    if make_key(cx, &ns_window).await {
        overlay.make_key();
        wait(cx, 150).await;
        let responder = panel
            .firstResponder()
            .map(|responder| class_name(&responder));
        r.check(
            "make_key: the overlay is the key window and its GPUIView the first responder",
            overlay.is_key()
                && !ns_window.isKeyWindow()
                && responder.as_deref() == Some("GPUIView"),
            format!(
                "overlay key {}, main key {}, first responder {responder:?}",
                overlay.is_key(),
                ns_window.isKeyWindow()
            ),
        );
        overlay.give_key_back();
        wait(cx, 150).await;
        r.check(
            "give_key_back: the main window is key again",
            ns_window.isKeyWindow() && !overlay.is_key(),
            format!(
                "main key {}, overlay key {}",
                ns_window.isKeyWindow(),
                overlay.is_key()
            ),
        );
    } else {
        r.skip(
            "make_key: the overlay is the key window and its GPUIView the first responder",
            NOT_ACTIVE,
        );
        r.skip("give_key_back: the main window is key again", NOT_ACTIVE);
    }

    // The pointer monitor hears moves over the main window and over its overlay.
    let heard: Rc<Cell<usize>> = Rc::default();
    {
        let heard = heard.clone();
        if let Some(h) = host.borrow_mut().as_mut() {
            h.on_pointer_move(move |_| heard.set(heard.get() + 1));
        }
    }
    for window in [&*ns_window, &*panel] {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::MouseMoved, NSPoint::new(30.0, 30.0), NSEventModifierFlags::empty(), uptime(), window.windowNumber(), None, 0, 0, 0.0,
        );
        if let Some(event) = event {
            app.sendEvent(&event);
        }
    }
    r.check(
        "on_pointer_move: a move over the main window and one over its overlay are both reported",
        heard.get() == 2,
        format!("heard {}", heard.get()),
    );

    // AppKit moves a child window with its parent.
    let before = panel.frame();
    let frame = ns_window.frame();
    ns_window.setFrameOrigin(NSPoint::new(frame.origin.x + 40.0, frame.origin.y - 30.0));
    wait(cx, 200).await;
    let after = panel.frame();
    r.check(
        "parent move: the overlay moves by the same amount",
        (after.origin.x - before.origin.x - 40.0).abs() < 0.5
            && (after.origin.y - before.origin.y + 30.0).abs() < 0.5,
        format!("{} -> {}", rect_str(before), rect_str(after)),
    );
    // A resize keeps the bottom-left offset, so show_at re-places it.
    let frame = ns_window.frame();
    ns_window.setFrame_display(
        NSRect::new(
            frame.origin,
            NSSize::new(frame.size.width - 150.0, frame.size.height + 120.0),
        ),
        true,
    );
    overlay.show_at(rect);
    wait(cx, 200).await;
    let expected = expected_screen(&ns_window, rect);
    r.check(
        "parent resize + show_at: the overlay is at the new expected frame",
        close(panel.frame(), expected),
        format!("{} vs {}", rect_str(panel.frame()), rect_str(expected)),
    );

    overlay.hide();
    r.check(
        "hide: overlay off screen and detached",
        !panel.isVisible() && panel.parentWindow().is_none() && !overlay.is_shown(),
        format!("visible {}", panel.isVisible()),
    );
    overlay.show_at(rect);
    r.check(
        "show_at after hide: attached again",
        is_child_of(&panel, &ns_window) && panel.isVisible(),
        String::new(),
    );
    cx.update(|cx| overlay.close(cx));
    wait(cx, 200).await;
    r.check(
        "close: overlay gone",
        !panel.isVisible() && panel.parentWindow().is_none(),
        String::new(),
    );

    // ---- a tab dragged out of its window (#29) ----
    dragged_out_checks(cx, &handle, &host, &ns_window, &mut r).await;

    // ---- the top strip's drag filler (P3c, H1) ----
    strip_checks(cx, mtm, &mut r).await;

    // ---- memory pressure on the main thread ----
    let subscription = pressure::subscribe(|level| println!("  pressure event: {level:?}"));
    r.check(
        "pressure::subscribe on the main thread installs a source",
        subscription.is_active(),
        String::new(),
    );
    drop(subscription);
    wait(cx, 100).await;
    r.check(
        "pressure: dropping the subscription cancels it without a crash",
        true,
        String::new(),
    );
    r
}
