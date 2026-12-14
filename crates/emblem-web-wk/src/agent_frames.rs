//! `WKFrameInfo` tracking and multi-frame `Effect::AgentSnapshot` evaluation (ADR-009 Slice 1b).
//!
//! Only installed in test worlds (`world.is_test()`). Uses public WebKit API exclusively:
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
    AgentAction, FRAME_NOT_FOUND_MESSAGE, SnapshotMode, agent_act_script,
    agent_snapshot_script_for_frame,
};
use emblem_primitives::ReplyId;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{
    WKContentWorld, WKFrameInfo, WKScriptMessage, WKScriptMessageHandler, WKUserContentController,
    WKUserScript, WKUserScriptInjectionTime, WKWebView,
};

use crate::delegates::Delegate;
use crate::{eval, wk};

/// Message handler name in `WKContentWorld` `"Emblem"` (invisible to the page's main world).
const HANDLER_NAME: &str = "emblemAgentFrame";

/// Maximum tracked child frames per tab (bounds memory and parallel eval fan-out).
const MAX_FRAMES_PER_TAB: usize = 32;

/// Isolated-world script injected into every frame (`forMainFrameOnly: false`) in test worlds.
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
/// Called only in test worlds (`world.is_test()`), once per fresh `WKUserContentController`.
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
fn eval_in_frame(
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

/// Executes `Effect::AgentAct` in `WKContentWorld` `"Emblem"` (JS path, `is_trusted: false`),
/// routing `f<M>:e<N>` refs to their tracked `WKFrameInfo`, and then captures a fresh post-action
/// snapshot so the engine can return a one-line result + short diff in a single round-trip.
pub(crate) fn act_on_tab(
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

    let act_script = agent_act_script(req.ref_id, req.action, req.value, req.keys, req.checked);
    let reply = req.reply;
    let max_chars = req.max_chars;
    let max_units = req.max_units;
    let web_after = web.clone();
    let del_after = delegate.clone();
    let world_after = world.clone();

    eval_in_frame(
        web,
        world,
        target_frame.as_deref(),
        &act_script,
        max_units,
        move |res| match res {
            Err(e) => events(WebEvent::EvalResult {
                reply,
                value: Err(e),
            }),
            Ok(act_json) => {
                if act_json.contains(r#""error":"#) {
                    events(WebEvent::EvalResult {
                        reply,
                        value: Ok(act_json),
                    });
                    return;
                }
                let outer_events = Rc::clone(&events);
                let combined: crate::Events = Rc::new(move |ev| {
                    if let WebEvent::EvalResult { value, .. } = ev {
                        let wrapped = value.map(|snap_json| {
                            format!(r#"{{"act":{act_json},"snapshot":{snap_json}}}"#)
                        });
                        outer_events(WebEvent::EvalResult {
                            reply,
                            value: wrapped,
                        });
                    }
                });
                snapshot_tab(
                    &web_after,
                    &del_after,
                    &world_after,
                    SnapshotRequest {
                        mode: SnapshotMode::Interactive,
                        ref_id: None,
                        frame: None,
                        max_chars,
                        reply,
                        max_units,
                    },
                    combined,
                );
            }
        },
    );
}
