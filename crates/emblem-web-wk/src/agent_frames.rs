//! `WKFrameInfo` tracking and multi-frame `Effect::AgentSnapshot` evaluation (ADR-009 Slice 1b).
//!
//! Installed in test worlds, and on the real profile when Agent access was on at launch, never in a
//! private tab there (`crate::tracks_agent_frames`). Uses public WebKit API exclusively:
//! - a `WKUserScript` (`forMainFrameOnly: false`) in `WKContentWorld` `"Emblem"` posts a tiny
//!   `"ready"` message from every child iframe (`window !== window.top`);
//! - `AgentFrameHandler` (`WKScriptMessageHandler` in the `"Emblem"` world) captures each child
//!   frame's `Retained<WKFrameInfo>` on the view's `Delegate` (capped at `MAX_FRAMES_PER_TAB`,
//!   cleared on main-frame navigation and dropped when the view is destroyed);
//! - `snapshot_tab` evaluates `agent_snapshot_script_for_frame` across the main frame and tracked
//!   child frames (or a single named `frame`) in `WKContentWorld` `"Emblem"`, working identically
//!   for same-origin and cross-origin iframes.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use emblem_engine::WebEvent;
use emblem_engine::cmds::{
    AgentAction, AgentWaitCondition, FRAME_NOT_FOUND_MESSAGE, FrameAim, FrameAimStep,
    LocateOutcome, MAX_SNAPSHOT_EVAL_UNITS, SnapshotMode, agent_act_locate_script,
    agent_act_script, agent_facts_script, agent_fill_form_script, agent_find_refs_script,
    agent_marks_script, agent_snapshot_script_for_frame, agent_wait_for_body, crop_png_to_rect,
    facts_frame, format_agent_act_result, parse_agent_act_locate, parse_agent_marks_payload,
    render_marks_on_png,
};
use emblem_primitives::ReplyId;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::NSImage;
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{
    WKContentWorld, WKFrameInfo, WKScriptMessage, WKScriptMessageHandler, WKUserContentController,
    WKUserScript, WKUserScriptInjectionTime, WKWebView,
};

use crate::delegates::Delegate;
use crate::{eval, wk};

/// Message handler name in `WKContentWorld` `"Emblem"` (invisible to the page's main world).
const HANDLER_NAME: &str = "emblemAgentFrame";

/// Maximum tracked child frames per tab (bounds memory and parallel eval fan-out).
pub(crate) const MAX_FRAMES_PER_TAB: usize = 32;

/// Isolated-world script injected into every frame (`forMainFrameOnly: false`).
const FRAME_REGISTER_SCRIPT: &str = "\
(function(){try{if(window!==window.top&&window.webkit&&window.webkit.messageHandlers&&window.webkit.messageHandlers.emblemAgentFrame){window.webkit.messageHandlers.emblemAgentFrame.postMessage('ready');}}catch(_){}})();";

/// Per-view table of tracked child `WKFrameInfo`s (lives on `Delegate`).
#[derive(Default)]
pub(crate) struct AgentFrames {
    next_id: u32,
    frames: Vec<(String, Retained<WKFrameInfo>)>,
}

impl AgentFrames {
    /// Records a child frame if not already tracked and under `MAX_FRAMES_PER_TAB`.
    pub(crate) fn register(&mut self, frame: Retained<WKFrameInfo>) {
        // SAFETY: `isMainFrame` is a property read on a live `WKFrameInfo` on the main thread.
        if unsafe { frame.isMainFrame() } {
            return;
        }
        let ptr = Retained::as_ptr(&frame);
        if self
            .frames
            .iter()
            .any(|(_, existing)| Retained::as_ptr(existing) == ptr)
        {
            return;
        }
        if self.frames.len() >= MAX_FRAMES_PER_TAB {
            return;
        }
        self.next_id = self.next_id.saturating_add(1);
        let id = format!("f{}", self.next_id);
        self.frames.push((id, frame));
    }

    /// Clears all tracked child frames (called on main-frame `didCommitNavigation:`).
    pub(crate) fn clear(&mut self) {
        self.frames.clear();
        self.next_id = 0;
    }

    /// Snapshot of all tracked `(frame_id, WKFrameInfo)` pairs.
    pub(crate) fn list(&self) -> Vec<(String, Retained<WKFrameInfo>)> {
        self.frames
            .iter()
            .map(|(id, f)| (id.clone(), f.clone()))
            .collect()
    }

    /// Looks up a single tracked child frame by id (`"f1"`, …).
    pub(crate) fn get(&self, frame_id: &str) -> Option<Retained<WKFrameInfo>> {
        self.frames
            .iter()
            .find(|(id, _)| id == frame_id)
            .map(|(_, f)| f.clone())
    }
}

define_class!(
    // SAFETY: NSObject is a valid superclass with no subclassing rules; no ivars; main thread
    // only. The protocol method has the exact signature WebKit declares.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemWkAgentFrameHandler"]
    pub(crate) struct AgentFrameHandler;

    // SAFETY: NSObjectProtocol has no requirements beyond being an NSObject.
    unsafe impl NSObjectProtocol for AgentFrameHandler {}

    // SAFETY: matches `WKScriptMessageHandler`'s declaration (objc2-web-kit's).
    unsafe impl WKScriptMessageHandler for AgentFrameHandler {
        // SAFETY: `- userContentController:didReceiveScriptMessage:`.
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            wk::guard(|| {
                // SAFETY: property reads on a live message on the main thread.
                let Some(web) = (unsafe { message.webView() }) else {
                    return;
                };
                // SAFETY: property read on a live message on the main thread.
                let frame = unsafe { message.frameInfo() };
                // SAFETY: property read on a live view on the main thread.
                let delegate = unsafe { web.navigationDelegate() };
                if let Some(delegate) = delegate.as_deref().and_then(|d| {
                    AsRef::<objc2::runtime::AnyObject>::as_ref(d).downcast_ref::<Delegate>()
                }) {
                    delegate.register_agent_frame(frame);
                }
            });
        }
    }
);

impl AgentFrameHandler {
    pub(crate) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's `init` on a freshly allocated object.
        unsafe { msg_send![super(this), init] }
    }
}

/// Installs the isolated-world frame-registration user script and handler on `controller`.
/// Called where `crate::tracks_agent_frames` says so, once per fresh `WKUserContentController`.
pub(crate) fn install(
    mtm: MainThreadMarker,
    controller: &WKUserContentController,
    handler: &AgentFrameHandler,
    world: &WKContentWorld,
) {
    // SAFETY: WKUserScript's initializer on a fresh allocation with live arguments on main thread.
    let script = unsafe {
        WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
            WKUserScript::alloc(mtm),
            &NSString::from_str(FRAME_REGISTER_SCRIPT),
            WKUserScriptInjectionTime::AtDocumentEnd,
            false,
            world,
        )
    };
    let handler = objc2::runtime::ProtocolObject::from_ref(handler);
    // SAFETY: live objects on the main thread; handler name added once per controller.
    unsafe {
        controller.addUserScript(&script);
        controller.addScriptMessageHandler_contentWorld_name(
            handler,
            world,
            &NSString::from_str(HANDLER_NAME),
        );
    }
}

/// Runs `script` in `world` on `web` in `frame` (`None` = main frame), calling `on_done` on the
/// main thread with `Result<String, String>`.
pub(crate) fn eval_in_frame(
    web: &WKWebView,
    world: &WKContentWorld,
    frame: Option<&WKFrameInfo>,
    script: &str,
    max_units: usize,
    on_done: impl Fn(Result<String, String>) + 'static,
) {
    let done = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        wk::guard(|| {
            let value = match NonNull::new(error) {
                // SAFETY: a non-null NSError that WebKit keeps alive for the call.
                Some(e) => Err(error_description(unsafe { e.as_ref() })),
                // SAFETY: WebKit passes a valid object or nil, alive for the call.
                None => eval::result_text(unsafe { result.as_ref() }, max_units),
            };
            on_done(value);
        })
    });
    // SAFETY: `web`, `script`, `frame`, `world` and `done` are live on the main thread.
    unsafe {
        web.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(script),
            frame,
            world,
            Some(&done),
        );
    }
}

fn error_description(error: &NSError) -> String {
    let text = error.localizedDescription();
    crate::text::text_of(&text, 512).unwrap_or_else(|| "frame evaluation failed".to_owned())
}

/// Arguments for `snapshot_tab`.
pub(crate) struct SnapshotRequest<'a> {
    pub(crate) mode: SnapshotMode,
    pub(crate) ref_id: Option<&'a str>,
    pub(crate) frame: Option<&'a str>,
    pub(crate) max_chars: usize,
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Executes `Effect::AgentSnapshot` on `web`, supporting both single-frame (`frame: Some(...)`)
/// and multi-frame (`frame: None`) snapshots in `WKContentWorld` `"Emblem"`.
pub(crate) fn snapshot_tab(
    web: &WKWebView,
    delegate: &Delegate,
    world: &WKContentWorld,
    req: SnapshotRequest<'_>,
    events: crate::Events,
) {
    let SnapshotRequest {
        mode,
        ref_id,
        frame,
        max_chars,
        reply,
        max_units,
    } = req;
    // 1. Explicit frame requested (`"main"` or `"f<N>"`).
    if let Some(fid) = frame {
        if fid == "main" {
            let script = agent_snapshot_script_for_frame(mode, ref_id, max_chars, "");
            eval_in_frame(web, world, None, &script, max_units, move |value| {
                events(WebEvent::EvalResult { reply, value });
            });
            return;
        }
        let Some(target_frame) = delegate.agent_frame(fid) else {
            let err_json = format!(r#"{{"error":"{FRAME_NOT_FOUND_MESSAGE}"}}"#);
            events(WebEvent::EvalResult {
                reply,
                value: Ok(err_json),
            });
            return;
        };
        let prefix = format!("{fid}:");
        let script = agent_snapshot_script_for_frame(mode, ref_id, max_chars, &prefix);
        eval_in_frame(
            web,
            world,
            Some(&target_frame),
            &script,
            max_units,
            move |value| {
                events(WebEvent::EvalResult { reply, value });
            },
        );
        return;
    }

    // 2. No explicit frame: if `ref_id` has a frame prefix (`"f1:e2"`), route directly to that
    //    frame so subtree snapshots work across frames too!
    if let Some(rid) = ref_id
        && let Some((fid, _)) = rid.split_once(':')
    {
        let Some(target_frame) = delegate.agent_frame(fid) else {
            let err_json = format!(r#"{{"error":"{FRAME_NOT_FOUND_MESSAGE}"}}"#);
            events(WebEvent::EvalResult {
                reply,
                value: Ok(err_json),
            });
            return;
        };
        let prefix = format!("{fid}:");
        let script = agent_snapshot_script_for_frame(mode, Some(rid), max_chars, &prefix);
        eval_in_frame(
            web,
            world,
            Some(&target_frame),
            &script,
            max_units,
            move |value| {
                events(WebEvent::EvalResult { reply, value });
            },
        );
        return;
    }

    // 3. Full tab snapshot: main frame + all tracked child frames.
    let children = delegate.agent_frames_list();
    let main_script = agent_snapshot_script_for_frame(mode, ref_id, max_chars, "");
    if children.is_empty() || ref_id.is_some() {
        eval_in_frame(web, world, None, &main_script, max_units, move |value| {
            events(WebEvent::EvalResult { reply, value });
        });
        return;
    }

    struct Collector {
        remaining: usize,
        main: Option<Result<String, String>>,
        children: Vec<(String, Option<String>)>,
        events: crate::Events,
        reply: ReplyId,
    }

    impl Collector {
        fn maybe_finish(&mut self) {
            if self.remaining > 0 {
                return;
            }
            let value = match self.main.take() {
                Some(Ok(main_json)) => {
                    let mut frames_buf = String::from("[");
                    let mut first = true;
                    for (fid, child_opt) in &self.children {
                        if let Some(child_json) = child_opt {
                            // Only include valid snapshot payloads (skip detached/error frames).
                            if child_json.starts_with('{') && !child_json.contains(r#""error":"#) {
                                if !first {
                                    frames_buf.push(',');
                                }
                                first = false;
                                frames_buf.push_str(r#"{"frame_id":""#);
                                frames_buf.push_str(fid);
                                frames_buf.push_str(r#"","snapshot":"#);
                                frames_buf.push_str(child_json);
                                frames_buf.push('}');
                            }
                        }
                    }
                    frames_buf.push(']');
                    Ok(format!(r#"{{"main":{main_json},"frames":{frames_buf}}}"#))
                }
                Some(Err(e)) => Err(e),
                None => Err("main frame snapshot missing".to_owned()),
            };
            (self.events)(WebEvent::EvalResult {
                reply: self.reply,
                value,
            });
        }
    }

    let child_slots: Vec<(String, Option<String>)> =
        children.iter().map(|(id, _)| (id.clone(), None)).collect();
    let collector = Rc::new(RefCell::new(Collector {
        remaining: 1 + children.len(),
        main: None,
        children: child_slots,
        events,
        reply,
    }));

    // Main frame eval.
    let c_main = Rc::clone(&collector);
    eval_in_frame(web, world, None, &main_script, max_units, move |res| {
        if let Ok(mut c) = c_main.try_borrow_mut() {
            c.main = Some(res);
            c.remaining = c.remaining.saturating_sub(1);
            c.maybe_finish();
        }
    });

    // Child frame evals (same-origin and cross-origin).
    for (idx, (fid, frame_info)) in children.into_iter().enumerate() {
        let prefix = format!("{fid}:");
        let child_script = agent_snapshot_script_for_frame(mode, None, max_chars, &prefix);
        let c_child = Rc::clone(&collector);
        eval_in_frame(
            web,
            world,
            Some(&frame_info),
            &child_script,
            max_units,
            move |res| {
                if let Ok(mut c) = c_child.try_borrow_mut() {
                    if let Ok(json) = res
                        && let Some(slot) = c.children.get_mut(idx)
                    {
                        slot.1 = Some(json);
                    }
                    c.remaining = c.remaining.saturating_sub(1);
                    c.maybe_finish();
                }
            },
        );
    }
}

/// Arguments for `act_on_tab`.
pub(crate) struct ActRequest<'a> {
    pub(crate) ref_id: &'a str,
    pub(crate) action: AgentAction,
    pub(crate) value: Option<&'a str>,
    pub(crate) keys: Option<&'a str>,
    pub(crate) checked: Option<bool>,
    pub(crate) max_chars: usize,
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Executes `Effect::AgentAct` in `WKContentWorld` `"Emblem"`, using native trusted AppKit
/// `NSEvent`s (`is_trusted: true`, ADR-009 Slice 1d) for main-frame `click`/`dblclick`/`hover`/
/// `press` actions and falling back cleanly to the isolated-world JS path (`is_trusted: false`)
/// for `fill`/`select`/`check`/`scroll`/`focus`, subframe refs (`f<M>:e<N>`), zero-area
/// elements, or unrecognized keys. Then captures a fresh post-action snapshot in one round-trip.
pub(crate) fn act_on_tab(
    web: &Retained<WKWebView>,
    delegate: &Retained<Delegate>,
    world: &Retained<WKContentWorld>,
    req: ActRequest<'_>,
    events: crate::Events,
) {
    delegate.agent_acts(req.action);
    if crate::agent_input::can_use_native(req.action, req.ref_id) {
        act_native_with_fallback(web, delegate, world, req, events);
        return;
    }
    act_js_path(web, delegate, world, req, events);
}

#[derive(Clone)]
struct ActContext {
    web: Retained<WKWebView>,
    delegate: Retained<Delegate>,
    world: Retained<WKContentWorld>,
    max_chars: usize,
    reply: ReplyId,
    max_units: usize,
    events: crate::Events,
}

fn finish_with_snapshot(ctx: ActContext, act_json: String) {
    let outer_events = Rc::clone(&ctx.events);
    let reply = ctx.reply;
    let combined: crate::Events = Rc::new(move |ev| {
        if let WebEvent::EvalResult { value, .. } = ev {
            let wrapped =
                value.map(|snap_json| format!(r#"{{"act":{act_json},"snapshot":{snap_json}}}"#));
            outer_events(WebEvent::EvalResult {
                reply,
                value: wrapped,
            });
        }
    });
    snapshot_tab(
        &ctx.web,
        &ctx.delegate,
        &ctx.world,
        SnapshotRequest {
            mode: SnapshotMode::Interactive,
            ref_id: None,
            frame: None,
            max_chars: ctx.max_chars,
            reply: ctx.reply,
            max_units: ctx.max_units,
        },
        combined,
    );
}

fn act_native_with_fallback(
    web: &Retained<WKWebView>,
    delegate: &Retained<Delegate>,
    world: &Retained<WKContentWorld>,
    req: ActRequest<'_>,
    events: crate::Events,
) {
    let locate_script = agent_act_locate_script(req.ref_id, req.action, req.keys);
    let fallback_script = agent_act_script(
        req.ref_id,
        req.action,
        req.value,
        req.keys,
        req.checked,
        None,
    );
    let action = req.action;
    let keys_owned = req.keys.map(str::to_owned);
    let ctx = ActContext {
        web: web.clone(),
        delegate: delegate.clone(),
        world: world.clone(),
        max_chars: req.max_chars,
        reply: req.reply,
        max_units: req.max_units,
        events,
    };

    eval_in_frame(
        web,
        world,
        None,
        &locate_script,
        req.max_units,
        move |res| match res {
            Err(e) => (ctx.events)(WebEvent::EvalResult {
                reply: ctx.reply,
                value: Err(e),
            }),
            Ok(raw) => match parse_agent_act_locate(&raw) {
                LocateOutcome::Error(err_json) => (ctx.events)(WebEvent::EvalResult {
                    reply: ctx.reply,
                    value: Ok(err_json),
                }),
                LocateOutcome::Ready {
                    x,
                    y,
                    summary,
                    url_before,
                } => {
                    // Again: a busy page may have taken its time to say where the element is.
                    ctx.delegate.agent_acts(action);
                    let dispatched = match action {
                        AgentAction::Press => keys_owned
                            .as_deref()
                            .is_some_and(|k| crate::agent_input::dispatch_key(&ctx.web, k)),
                        _ => crate::agent_input::dispatch_mouse(&ctx.web, action, x, y),
                    };
                    if dispatched {
                        let ctx_settle = ctx.clone();
                        crate::agent_input::after_ms(
                            crate::agent_input::POST_INPUT_SETTLE_MS,
                            move || {
                                // SAFETY: `ctx_settle.web` is a live retained `WKWebView` on the
                                // main thread; reading its current `URL` is memory-safe.
                                let url_after = unsafe { ctx_settle.web.URL() }
                                    .and_then(|u| u.absoluteString())
                                    .map(|s| s.to_string())
                                    .unwrap_or_default();
                                let navigated = !url_after.is_empty() && url_after != url_before;
                                let act_json =
                                    format_agent_act_result(&summary, true, navigated, &url_before);
                                finish_with_snapshot(ctx_settle, act_json);
                            },
                        );
                        return;
                    }
                    run_js_script_then_snapshot(ctx.clone(), None, &fallback_script);
                }
                LocateOutcome::Fallback => {
                    run_js_script_then_snapshot(ctx.clone(), None, &fallback_script);
                }
            },
        },
    );
}

fn act_js_path(
    web: &Retained<WKWebView>,
    delegate: &Retained<Delegate>,
    world: &Retained<WKContentWorld>,
    req: ActRequest<'_>,
    events: crate::Events,
) {
    let target_frame = if let Some((fid, _)) = req.ref_id.split_once(':') {
        match delegate.agent_frame(fid) {
            Some(f) => Some(f),
            None => {
                let err_json = format!(r#"{{"error":"{FRAME_NOT_FOUND_MESSAGE}"}}"#);
                events(WebEvent::EvalResult {
                    reply: req.reply,
                    value: Ok(err_json),
                });
                return;
            }
        }
    } else {
        None
    };

    let act_script = agent_act_script(
        req.ref_id,
        req.action,
        req.value,
        req.keys,
        req.checked,
        None,
    );
    let ctx = ActContext {
        web: web.clone(),
        delegate: delegate.clone(),
        world: world.clone(),
        max_chars: req.max_chars,
        reply: req.reply,
        max_units: req.max_units,
        events,
    };
    let frames = delegate
        .agent_frames_list()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    match FrameAim::start(req.ref_id, req.action, frames) {
        Some((aim, step)) => aim_in_frame(ctx, target_frame, act_script, aim, step),
        None => run_js_script_then_snapshot(ctx, target_frame, &act_script),
    }
}

/// Walks `aim` from the frame of a click to the page (#156): each step's script runs in the frame it
/// names, and `act_script` runs only when nothing on the way is over the target.
fn aim_in_frame(
    ctx: ActContext,
    target_frame: Option<Retained<WKFrameInfo>>,
    act_script: String,
    aim: FrameAim,
    step: FrameAimStep,
) {
    let (frame, script) = match step {
        FrameAimStep::Click => return run_js_script_then_snapshot(ctx, target_frame, &act_script),
        FrameAimStep::Refuse(error) => {
            return (ctx.events)(WebEvent::EvalResult {
                reply: ctx.reply,
                value: Ok(error),
            });
        }
        FrameAimStep::Eval { frame, script } => (frame, script),
    };
    let info = match &frame {
        None => None,
        Some(id) => match ctx.delegate.agent_frame(id) {
            Some(info) => Some(info),
            None => {
                let mut aim = aim;
                let next = aim.answer("");
                return aim_in_frame(ctx, target_frame, act_script, aim, next);
            }
        },
    };
    let (web, world, max_units) = (ctx.web.clone(), ctx.world.clone(), ctx.max_units);
    eval_in_frame(
        &web,
        &world,
        info.as_deref(),
        &script,
        max_units,
        move |res| {
            let mut aim = aim.clone();
            let next = aim.answer(&res.unwrap_or_default());
            aim_in_frame(
                ctx.clone(),
                target_frame.clone(),
                act_script.clone(),
                aim,
                next,
            );
        },
    );
}

fn run_js_script_then_snapshot(
    ctx: ActContext,
    target_frame: Option<Retained<WKFrameInfo>>,
    act_script: &str,
) {
    let web_for_eval = ctx.web.clone();
    let world_for_eval = ctx.world.clone();
    let max_units = ctx.max_units;
    eval_in_frame(
        &web_for_eval,
        &world_for_eval,
        target_frame.as_deref(),
        act_script,
        max_units,
        move |res| match res {
            Err(e) => (ctx.events)(WebEvent::EvalResult {
                reply: ctx.reply,
                value: Err(e),
            }),
            Ok(act_json) => {
                if act_json.contains(r#""error":"#) {
                    (ctx.events)(WebEvent::EvalResult {
                        reply: ctx.reply,
                        value: Ok(act_json),
                    });
                    return;
                }
                finish_with_snapshot(ctx.clone(), act_json);
            }
        },
    );
}

/// Arguments for `fill_form_on_tab`.
pub(crate) struct FillFormRequest<'a> {
    pub(crate) fields: &'a [(String, String)],
    pub(crate) max_chars: usize,
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Executes `Effect::AgentFillForm` in `WKContentWorld` `"Emblem"` and chains a post-action
/// snapshot so the engine returns per-field results + short diff in one round-trip.
pub(crate) fn fill_form_on_tab(
    web: &Retained<WKWebView>,
    delegate: &Retained<Delegate>,
    world: &Retained<WKContentWorld>,
    req: FillFormRequest<'_>,
    events: crate::Events,
) {
    // Route to a single target frame if all fields share one frame prefix (`f<M>:`), otherwise
    // main frame. (Mixed cross-frame fills fall back to main frame where unknown refs report
    // `stale-ref` cleanly.)
    let frame_prefix = req
        .fields
        .first()
        .and_then(|(r, _)| r.split_once(':').map(|(f, _)| f));
    let target_frame = if let Some(fid) = frame_prefix
        && req
            .fields
            .iter()
            .all(|(r, _)| r.split_once(':').map(|(f, _)| f) == Some(fid))
    {
        match delegate.agent_frame(fid) {
            Some(f) => Some(f),
            None => {
                let err_json = format!(r#"{{"error":"{FRAME_NOT_FOUND_MESSAGE}"}}"#);
                events(WebEvent::EvalResult {
                    reply: req.reply,
                    value: Ok(err_json),
                });
                return;
            }
        }
    } else {
        None
    };

    let script = agent_fill_form_script(req.fields, None);
    let ctx = ActContext {
        web: web.clone(),
        delegate: delegate.clone(),
        world: world.clone(),
        max_chars: req.max_chars,
        reply: req.reply,
        max_units: req.max_units,
        events,
    };
    let web_for_eval = ctx.web.clone();
    let world_for_eval = ctx.world.clone();
    let max_units = ctx.max_units;
    eval_in_frame(
        &web_for_eval,
        &world_for_eval,
        target_frame.as_deref(),
        &script,
        max_units,
        move |res| match res {
            Err(e) => (ctx.events)(WebEvent::EvalResult {
                reply: ctx.reply,
                value: Err(e),
            }),
            Ok(fill_json) => {
                if fill_json.contains(r#""error":"#) && !fill_json.contains(r#""results":"#) {
                    (ctx.events)(WebEvent::EvalResult {
                        reply: ctx.reply,
                        value: Ok(fill_json),
                    });
                    return;
                }
                let outer_events = Rc::clone(&ctx.events);
                let reply = ctx.reply;
                let combined: crate::Events = Rc::new(move |ev| {
                    if let WebEvent::EvalResult { value, .. } = ev {
                        let wrapped = value.map(|snap_json| {
                            format!(r#"{{"fill":{fill_json},"snapshot":{snap_json}}}"#)
                        });
                        outer_events(WebEvent::EvalResult {
                            reply,
                            value: wrapped,
                        });
                    }
                });
                snapshot_tab(
                    &ctx.web,
                    &ctx.delegate,
                    &ctx.world,
                    SnapshotRequest {
                        mode: SnapshotMode::Interactive,
                        ref_id: None,
                        frame: None,
                        max_chars: ctx.max_chars,
                        reply: ctx.reply,
                        max_units: ctx.max_units,
                    },
                    combined,
                );
            }
        },
    );
}

/// Arguments for `facts_on_tab`.
pub(crate) struct FactsRequest<'a> {
    pub(crate) refs: &'a [String],
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Executes `Effect::AgentElementFacts` (ADR-010 decision 5, MCP 3e-i): `agent_facts.js` in
/// `WKContentWorld` `"Emblem"` of the frame that holds the refs (`facts_frame`), answering
/// `WebEvent::EvalResult`. It reads the elements and changes nothing. WebView2's twin is
/// `emblem_web_wv2::agent::facts_on_tab`.
pub(crate) fn facts_on_tab(
    web: &Retained<WKWebView>,
    delegate: &Retained<Delegate>,
    world: &Retained<WKContentWorld>,
    req: FactsRequest<'_>,
    events: crate::Events,
) {
    let reply = req.reply;
    let target_frame = match facts_frame(req.refs) {
        Some(fid) => match delegate.agent_frame(fid) {
            Some(f) => Some(f),
            None => {
                let err_json = format!(r#"{{"error":"{FRAME_NOT_FOUND_MESSAGE}"}}"#);
                events(WebEvent::EvalResult {
                    reply,
                    value: Ok(err_json),
                });
                return;
            }
        },
        None => None,
    };
    let script = agent_facts_script(req.refs);
    eval_in_frame(
        web,
        world,
        target_frame.as_deref(),
        &script,
        req.max_units,
        move |value| events(WebEvent::EvalResult { reply, value }),
    );
}

/// Arguments for `wait_for_on_tab`.
pub(crate) struct WaitForRequest<'a> {
    pub(crate) condition: AgentWaitCondition,
    pub(crate) value: Option<&'a str>,
    pub(crate) timeout_ms: u64,
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Executes `Effect::AgentWaitFor` via `callAsyncJavaScript` in `WKContentWorld` `"Emblem"`.
pub(crate) fn wait_for_on_tab(
    web: &WKWebView,
    delegate: &Delegate,
    world: &WKContentWorld,
    req: WaitForRequest<'_>,
    events: crate::Events,
) {
    let target_frame = if matches!(
        req.condition,
        AgentWaitCondition::RefVisible | AgentWaitCondition::RefGone
    ) && let Some(rid) = req.value
        && let Some((fid, _)) = rid.split_once(':')
    {
        match delegate.agent_frame(fid) {
            Some(f) => Some(f),
            None => {
                let err_json = format!(r#"{{"error":"{FRAME_NOT_FOUND_MESSAGE}"}}"#);
                events(WebEvent::EvalResult {
                    reply: req.reply,
                    value: Ok(err_json),
                });
                return;
            }
        }
    } else {
        None
    };

    let reply = req.reply;
    let max_units = req.max_units;
    let done = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        wk::guard(|| {
            let value = match NonNull::new(error) {
                // SAFETY: WebKit passes a live NSError for the duration of the completion block.
                Some(e) => Err(eval::error_text(unsafe { e.as_ref() })),
                // SAFETY: WebKit passes a live object or nil for the duration of the block.
                None => eval::result_text(unsafe { result.as_ref() }, max_units),
            };
            events(WebEvent::EvalResult { reply, value });
        });
    });

    let cond_ns = NSString::from_str(req.condition.as_str());
    let val_ns = NSString::from_str(req.value.unwrap_or(""));
    let timeout_ns = NSNumber::new_u64(req.timeout_ms);
    let keys = [
        &*NSString::from_str("condition"),
        &*NSString::from_str("value"),
        &*NSString::from_str("timeoutMs"),
    ];
    let values: [&AnyObject; 3] = [&cond_ns, &val_ns, &timeout_ns];
    let arguments: Retained<NSDictionary<NSString, AnyObject>> =
        NSDictionary::from_slices(&keys, &values);

    // SAFETY: `web`, the script body, the arguments (strings and number only), `world`, optional
    // `WKFrameInfo`, and the completion block are live on the main thread; WebKit copies the
    // completion block and invokes it once on the main thread when the Promise settles.
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(agent_wait_for_body()),
            Some(&arguments),
            target_frame.as_deref(),
            world,
            Some(&done),
        );
    }
}

/// Arguments for `find_refs_on_tab`.
pub(crate) struct FindRefsRequest<'a> {
    pub(crate) query: &'a str,
    pub(crate) max_results: usize,
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Executes `Effect::AgentFindRefs` across the main frame and tracked child frames in
/// `WKContentWorld` `"Emblem"`.
pub(crate) fn find_refs_on_tab(
    web: &WKWebView,
    delegate: &Delegate,
    world: &WKContentWorld,
    req: FindRefsRequest<'_>,
    events: crate::Events,
) {
    let FindRefsRequest {
        query,
        max_results,
        reply,
        max_units,
    } = req;
    let script = agent_find_refs_script(query, max_results, "");
    let children = delegate.agent_frames_list();
    if children.is_empty() {
        eval_in_frame(web, world, None, &script, max_units, move |value| {
            events(WebEvent::EvalResult { reply, value });
        });
        return;
    }

    struct FindCollector {
        remaining: usize,
        main: Option<Result<String, String>>,
        children: Vec<Option<String>>,
        events: crate::Events,
        reply: ReplyId,
    }

    impl FindCollector {
        fn maybe_finish(&mut self) {
            if self.remaining > 0 {
                return;
            }
            let value = match self.main.take() {
                Some(Ok(main_json)) => {
                    let mut buf = String::from("[");
                    let mut first = true;
                    for child_json in self.children.iter().flatten() {
                        if child_json.starts_with('{') {
                            if !first {
                                buf.push(',');
                            }
                            first = false;
                            buf.push_str(child_json);
                        }
                    }
                    buf.push(']');
                    Ok(format!(r#"{{"main":{main_json},"frames":{buf}}}"#))
                }
                Some(Err(e)) => Err(e),
                None => Err("missing main frame findRefs result".to_owned()),
            };
            (self.events)(WebEvent::EvalResult {
                reply: self.reply,
                value,
            });
        }
    }

    let collector = Rc::new(RefCell::new(FindCollector {
        remaining: 1 + children.len(),
        main: None,
        children: vec![None; children.len()],
        events,
        reply,
    }));

    let c_main = Rc::clone(&collector);
    eval_in_frame(web, world, None, &script, max_units, move |res| {
        if let Ok(mut c) = c_main.try_borrow_mut() {
            c.main = Some(res);
            c.remaining = c.remaining.saturating_sub(1);
            c.maybe_finish();
        }
    });

    for (idx, (fid, frame_info)) in children.into_iter().enumerate() {
        let c_child = Rc::clone(&collector);
        eval_in_frame(
            web,
            world,
            Some(&frame_info),
            &agent_find_refs_script(query, max_results, &format!("{fid}:")),
            max_units,
            move |res| {
                if let Ok(mut c) = c_child.try_borrow_mut() {
                    if let Ok(json) = res
                        && let Some(slot) = c.children.get_mut(idx)
                    {
                        *slot = Some(json);
                    }
                    c.remaining = c.remaining.saturating_sub(1);
                    c.maybe_finish();
                }
            },
        );
    }
}

/// Arguments for `screenshot_with_marks`.
pub(crate) struct AgentScreenshotRequest<'a> {
    pub(crate) name: &'a str,
    pub(crate) marks: bool,
    pub(crate) ref_id: Option<&'a str>,
    pub(crate) reply: ReplyId,
}

/// Executes `Effect::AgentScreenshot`: reads ref bounding boxes in `WKContentWorld` `"Emblem"`
/// (read-only, never mutating the DOM), captures `WKWebView` PNG bytes, composites host-drawn
/// set-of-marks boxes/labels and/or crops to `ref_id` in Rust, and writes the PNG atomically.
pub(crate) fn screenshot_with_marks(
    web: &Retained<WKWebView>,
    world: &Retained<WKContentWorld>,
    profile_dir: std::path::PathBuf,
    req: AgentScreenshotRequest<'_>,
    events: crate::Events,
) {
    let reply = req.reply;
    if !crate::snapshot::is_screenshot_name(req.name) {
        events(WebEvent::ScreenshotDone { reply, ok: false });
        return;
    }
    let script = agent_marks_script(req.marks, req.ref_id);
    let name = req.name.to_owned();
    let want_marks = req.marks;
    let web_after = web.clone();
    eval_in_frame(
        web,
        world,
        None,
        &script,
        MAX_SNAPSHOT_EVAL_UNITS,
        move |res| {
            let Ok(raw) = res else {
                events(WebEvent::ScreenshotDone { reply, ok: false });
                return;
            };
            let Ok(payload) = parse_agent_marks_payload(&raw) else {
                events(WebEvent::ScreenshotDone { reply, ok: false });
                return;
            };
            let events_snap = Rc::clone(&events);
            let dir_snap = profile_dir.clone();
            let name_snap = name.clone();
            let done = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
                wk::guard(|| {
                    // SAFETY: WebKit passes a valid NSImage or nil for the duration of the block.
                    let raw_png = unsafe { image.as_ref() }.and_then(crate::snapshot::png_bytes);
                    let final_png = raw_png.and_then(|mut png| {
                        if want_marks && !payload.marks.is_empty() {
                            png = render_marks_on_png(
                                &png,
                                &payload.marks,
                                payload.viewport_width,
                                payload.viewport_height,
                            )
                            .ok()?;
                        }
                        if let Some(ref target) = payload.target {
                            png = crop_png_to_rect(
                                &png,
                                target,
                                payload.viewport_width,
                                payload.viewport_height,
                            )
                            .ok()?;
                        }
                        Some(png)
                    });
                    let ok = final_png.is_some_and(|png| {
                        crate::snapshot::write_screenshot(&dir_snap, &name_snap, &png).is_ok()
                    });
                    events_snap(WebEvent::ScreenshotDone { reply, ok });
                });
            });
            // SAFETY: `web_after` and `done` are live on the main thread; nil configuration
            // snapshots the visible bounds; WebKit copies the completion block and calls it once.
            unsafe {
                web_after.takeSnapshotWithConfiguration_completionHandler(None, &done);
            }
        },
    );
}
