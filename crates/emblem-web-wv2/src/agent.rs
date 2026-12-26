//! WebView2 CDP implementation of `emblem-mcp` v2 Phase 1 `agent.*` commands (ADR-009 Slice 1g).
//!
//! Uses Chromium DevTools Protocol over `ICoreWebView2::CallDevToolsProtocolMethod` and
//! `ICoreWebView2_11::CallDevToolsProtocolMethodForSession`:
//! - Isolated world `"Emblem"` via `Page.createIsolatedWorld` + `Runtime.evaluate` (never touches
//!   the page's main JS world);
//! - Multi-frame discovery (`Page.getFrameTree` + OOPIF `Target.getTargets`/`Target.attachToTarget`
//!   with `flatten: true`, only this tab's own, capped at 32 frames per tab);
//! - Native trusted input (`is_trusted: true`) via CDP `Input.dispatchMouseEvent` and
//!   `Input.dispatchKeyEvent` for main-frame `click`/`dblclick`/`hover`/`press`, with isolated-world
//!   JS fallback (`is_trusted: false`) for `fill`/`select`/`check`/`scroll`/`focus`, subframe refs,
//!   zero-area elements, or unrecognized key names;
//! - Async `agent.waitFor` via `Runtime.evaluate { awaitPromise: true }`;
//! - Host-drawn set-of-marks and element crops via `CapturePreview` + `emblem_engine::cmds::render_marks_on_png`
//!   / `crop_png_to_rect` (never mutating the DOM).

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use emblem_engine::WebEvent;
use emblem_engine::cmds::{
    ACT_UNREAD_PREFIX, AgentAction, AgentWaitCondition, FRAME_NOT_FOUND_MESSAGE, FrameAim,
    FrameAimStep, LocateOutcome, MAX_SNAPSHOT_EVAL_UNITS, SnapshotMode, agent_act_locate_script,
    agent_act_script, agent_cancel_script, agent_facts_script, agent_fill_form_script,
    agent_find_refs_script, agent_marks_script, agent_snapshot_script_for_frame,
    agent_wait_for_body, crop_png_to_rect, facts_frame, format_agent_act_result,
    parse_agent_act_locate, parse_agent_marks_payload, render_marks_on_png,
};
use emblem_primitives::ReplyId;
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;

use crate::cdp::{self, EvalInFrameRequest, MAX_FRAMES_PER_TAB};
use crate::{Events, snapshot, view};

/// Isolated world name shared with macOS (`WKContentWorld` `"Emblem"`).
const AGENT_WORLD: &str = "Emblem";

/// One tracked child frame (same-process or flattened OOPIF CDP session).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrameTarget {
    pub(crate) frame_id: String,
    pub(crate) session_id: Option<String>,
}

/// Per-view map of tracked child frame labels (`f1`, `f2`, ...) cleared on main-frame navigation.
#[derive(Default, Clone)]
pub(crate) struct AgentFrames {
    entries: Rc<RefCell<Vec<(String, FrameTarget)>>>,
    /// The document (its CDP loader id) an off-screen action last drew ([`dispatch_off_screen`]).
    drawn: Rc<RefCell<Option<String>>>,
    /// The calls whose session ended while they ran (`Effect::AgentCancel`).
    stopped: Rc<RefCell<BTreeSet<ReplyId>>>,
    /// How many times the tab started to go to another page, and whether the last one is still on
    /// its way (nothing of it has arrived).
    leaving: Rc<Cell<(u32, bool)>>,
    /// How many documents the tab has begun to show.
    documents: Rc<Cell<u32>>,
    names: Rc<RefCell<FrameNames>>,
}

/// The labels given to the frames of one document (its CDP loader id): a frame keeps its own when
/// others come and go, and no other frame gets it, so `f1:e3` is never an element of another one.
#[derive(Default)]
struct FrameNames {
    document: Option<String>,
    /// CDP frame ids; the first is `f1`.
    frames: Vec<String>,
}

impl AgentFrames {
    pub(crate) fn clear(&self) {
        self.entries.borrow_mut().clear();
        self.arrived();
    }

    /// The tab started to go to another page (`NavigationStarting`).
    pub(crate) fn leaves(&self) {
        self.leaving
            .set((self.leaving.get().0.wrapping_add(1), true));
    }

    /// It begins to show a new document, at the same address too (`ContentLoading`).
    pub(crate) fn shows_a_document(&self) {
        self.documents.set(self.documents.get().wrapping_add(1));
        self.arrived();
    }

    /// The labels start again when the tab shows another document.
    fn names_of(&self, document: Option<String>) {
        let mut names = self.names.borrow_mut();
        if names.document != document || document.is_none() {
            *names = FrameNames {
                document,
                frames: Vec::new(),
            };
        }
    }

    fn name(&self, frame_id: &str) -> String {
        let frames = &mut self.names.borrow_mut().frames;
        let known = frames.iter().position(|id| id == frame_id);
        let at = known.unwrap_or_else(|| {
            frames.push(frame_id.to_owned());
            frames.len().saturating_sub(1)
        });
        format!("f{}", at.saturating_add(1))
    }

    /// It shows that page now, or will not.
    pub(crate) fn arrived(&self) {
        self.leaving.set((self.leaving.get().0, false));
    }

    /// Is the tab on its way to a page it started for after `since` starts?
    fn is_leaving(&self, since: u32) -> bool {
        let (starts, on_its_way) = self.leaving.get();
        on_its_way && starts != since
    }

    fn stop(&self, reply: ReplyId) {
        self.stopped.borrow_mut().insert(reply);
    }

    /// Asked right before input is sent: finding the target and drawing the page take time.
    fn is_stopped(&self, reply: ReplyId) -> bool {
        self.stopped.borrow().contains(&reply)
    }

    fn is_drawn(&self, document: &str) -> bool {
        !document.is_empty() && self.drawn.borrow().as_deref() == Some(document)
    }

    fn set_drawn(&self, document: String) {
        *self.drawn.borrow_mut() = Some(document);
    }

    pub(crate) fn replace(&self, list: Vec<(String, FrameTarget)>) {
        let mut guard = self.entries.borrow_mut();
        guard.clear();
        guard.extend(list.into_iter().take(MAX_FRAMES_PER_TAB));
    }

    pub(crate) fn get(&self, label: &str) -> Option<FrameTarget> {
        self.entries
            .borrow()
            .iter()
            .find(|(k, _)| k == label)
            .map(|(_, v)| v.clone())
    }

    pub(crate) fn list(&self) -> Vec<(String, FrameTarget)> {
        self.entries.borrow().clone()
    }
}

/// Arguments for `snapshot_tab`.
pub(crate) struct SnapshotRequest {
    pub(crate) mode: SnapshotMode,
    pub(crate) ref_id: Option<String>,
    pub(crate) frame: Option<String>,
    pub(crate) max_chars: usize,
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Arguments for `act_on_tab`.
pub(crate) struct ActRequest {
    pub(crate) ref_id: String,
    pub(crate) action: AgentAction,
    pub(crate) value: Option<String>,
    pub(crate) keys: Option<String>,
    pub(crate) checked: Option<bool>,
    pub(crate) max_chars: usize,
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Arguments for `fill_form_on_tab`.
pub(crate) struct FillFormRequest {
    pub(crate) fields: Vec<(String, String)>,
    pub(crate) max_chars: usize,
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Arguments for `facts_on_tab`.
pub(crate) struct FactsRequest {
    pub(crate) refs: Vec<String>,
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Arguments for `wait_for_on_tab`.
pub(crate) struct WaitForRequest {
    pub(crate) condition: AgentWaitCondition,
    pub(crate) value: Option<String>,
    pub(crate) timeout_ms: u64,
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Arguments for `find_refs_on_tab`.
pub(crate) struct FindRefsRequest {
    pub(crate) query: String,
    pub(crate) max_results: usize,
    pub(crate) reply: ReplyId,
    pub(crate) max_units: usize,
}

/// Arguments for `screenshot_with_marks`.
pub(crate) struct AgentScreenshotRequest {
    pub(crate) name: String,
    pub(crate) marks: bool,
    pub(crate) ref_id: Option<String>,
    pub(crate) reply: ReplyId,
}

/// The OOPIF `iframe` target ids of this tab in a `Target.getTargets` reply, at most `budget`.
///
/// **The reply lists the frames of every tab, private ones too.** Only a frame whose parent is one of
/// `own` (the main frame and the frames of its process), or a frame found that way, is this tab's.
/// One that names no parent, or one that is not known, is left out.
fn parse_oopif_targets(targets_json: &str, own: &[String], budget: usize) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<Value>(targets_json) else {
        return Vec::new();
    };
    let Some(infos) = val.get("targetInfos").and_then(Value::as_array) else {
        return Vec::new();
    };
    // Id, and what it is in: the target (`parentId`) and the very frame (`parentFrameId`).
    let mut left: Vec<(&str, [Option<&str>; 2])> = infos
        .iter()
        .filter(|info| info.get("type").and_then(Value::as_str) == Some("iframe"))
        .filter_map(|info| {
            let text = |key: &str| info.get(key).and_then(Value::as_str);
            Some((text("targetId")?, [text("parentId"), text("parentFrameId")]))
        })
        .filter(|(id, _)| !own.iter().any(|o| o == id))
        .collect();
    let mut found: Vec<&str> = Vec::new();
    // Each round takes the frames one level further down; the list is in no order.
    loop {
        let (mine, others): (Vec<_>, Vec<_>) = left.into_iter().partition(|(_, parents)| {
            parents
                .iter()
                .flatten()
                .any(|p| found.contains(p) || own.iter().any(|o| o == p))
        });
        if mine.is_empty() {
            break;
        }
        found.extend(mine.into_iter().map(|(id, _)| id));
        left = others;
    }
    found.into_iter().take(budget).map(str::to_owned).collect()
}

/// Discovers the main frame and child frames (same-process via `Page.getFrameTree` plus OOPIF
/// iframes via `Target.getTargets` + `Target.attachToTarget { flatten: true }`), calling `done`
/// with `(main_frame_id, tracked_children)`.
fn discover_frames(
    webview: &ICoreWebView2,
    frames: &AgentFrames,
    done: impl FnOnce(Option<(String, Vec<(String, FrameTarget)>)>) + 'static,
) {
    type DoneSlot =
        Rc<RefCell<Option<Box<dyn FnOnce(Option<(String, Vec<(String, FrameTarget)>)>)>>>>;
    let slot: DoneSlot = Rc::new(RefCell::new(Some(Box::new(done))));
    let wv1 = webview.clone();
    let frames1 = frames.clone();
    cdp::call(webview, "Page.getFrameTree", &json!({}), move |tree_json| {
        let Some((main_id, same_proc)) = tree_json.as_deref().and_then(cdp::collect_frame_tree)
        else {
            if let Some(f) = slot.borrow_mut().take() {
                f(None);
            }
            return;
        };

        frames1.names_of(tree_json.as_deref().and_then(cdp::main_loader_id));
        let mut base_list: Vec<(String, FrameTarget)> = same_proc
            .iter()
            .map(|fid| {
                (
                    frames1.name(fid),
                    FrameTarget {
                        frame_id: fid.clone(),
                        session_id: None,
                    },
                )
            })
            .collect();

        let remaining_budget = MAX_FRAMES_PER_TAB.saturating_sub(base_list.len());
        if remaining_budget == 0 {
            frames1.replace(base_list.clone());
            if let Some(f) = slot.borrow_mut().take() {
                f(Some((main_id, base_list)));
            }
            return;
        }

        let wv2 = wv1.clone();
        let mut own = same_proc;
        own.push(main_id.clone());
        cdp::call(&wv1, "Target.getTargets", &json!({}), move |targets_json| {
            let oopifs = targets_json
                .as_deref()
                .map(|j| parse_oopif_targets(j, &own, remaining_budget))
                .unwrap_or_default();

            if oopifs.is_empty() {
                frames1.replace(base_list.clone());
                if let Some(f) = slot.borrow_mut().take() {
                    f(Some((main_id, base_list)));
                }
                return;
            }

            struct AttachCollector {
                remaining: usize,
                main_id: String,
                base_list: Vec<(String, FrameTarget)>,
                attached: Vec<Option<FrameTarget>>,
                frames: AgentFrames,
                slot: DoneSlot,
            }

            impl AttachCollector {
                fn maybe_finish(&mut self) {
                    if self.remaining > 0 {
                        return;
                    }
                    let mut list = std::mem::take(&mut self.base_list);
                    for target in self.attached.iter().flatten() {
                        if list.len() >= MAX_FRAMES_PER_TAB {
                            break;
                        }
                        let label = self.frames.name(&target.frame_id);
                        list.push((label, target.clone()));
                    }
                    self.frames.replace(list.clone());
                    if let Some(f) = self.slot.borrow_mut().take() {
                        f(Some((self.main_id.clone(), list)));
                    }
                }
            }

            let collector = Rc::new(RefCell::new(AttachCollector {
                remaining: oopifs.len(),
                main_id,
                base_list: std::mem::take(&mut base_list),
                attached: vec![None; oopifs.len()],
                frames: frames1,
                slot,
            }));

            for (idx, tid) in oopifs.into_iter().enumerate() {
                let c_ref = Rc::clone(&collector);
                let tid_for_cb = tid.clone();
                cdp::call(
                    &wv2,
                    "Target.attachToTarget",
                    &json!({ "targetId": tid, "flatten": true }),
                    move |att_json| {
                        let sid = att_json
                            .as_deref()
                            .and_then(|s| serde_json::from_str::<Value>(s).ok())
                            .and_then(|v| {
                                v.get("sessionId")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned)
                            });
                        if let Ok(mut c) = c_ref.try_borrow_mut() {
                            if let Some(session_id) = sid
                                && let Some(entry) = c.attached.get_mut(idx)
                            {
                                *entry = Some(FrameTarget {
                                    frame_id: tid_for_cb,
                                    session_id: Some(session_id),
                                });
                            }
                            c.remaining = c.remaining.saturating_sub(1);
                            c.maybe_finish();
                        }
                    },
                );
            }
        });
    });
}

/// Evaluates `expression` in isolated world `"Emblem"` on `(frame_id, session_id)` and delivers
/// `Result<String, String>` (enforcing `max_units`).
fn eval_agent_str(
    webview: &ICoreWebView2,
    frame_id: &str,
    session_id: Option<&str>,
    expression: String,
    await_promise: bool,
    max_units: usize,
    done: impl FnOnce(Result<String, String>) + 'static,
) {
    cdp::eval_in_frame(
        webview,
        EvalInFrameRequest {
            frame_id,
            session_id,
            world_name: AGENT_WORLD,
            expression,
            user_gesture: false,
            await_promise,
        },
        move |raw| match raw
            .as_deref()
            .and_then(|s| cdp::extract_string_result(s, max_units))
        {
            Some(text) => done(Ok(text)),
            None => done(Err("CDP isolated-world evaluation failed".to_owned())),
        },
    );
}

/// Executes `Effect::AgentSnapshot` on WebView2 across main + child/OOPIF frames in `"Emblem"`.
pub(crate) fn snapshot_tab(
    webview: &ICoreWebView2,
    frames: &AgentFrames,
    req: SnapshotRequest,
    events: Events,
) {
    let SnapshotRequest {
        mode,
        ref_id,
        frame,
        max_chars,
        reply,
        max_units,
    } = req;

    // 1. Explicit child frame (`frame: Some("f<N>")`) or frame-prefixed ref (`ref_id: Some("f1:e2")`).
    let requested_child = frame.as_deref().filter(|f| *f != "main").or_else(|| {
        ref_id
            .as_deref()
            .and_then(|r| r.split_once(':').map(|(f, _)| f))
    });

    if let Some(fid) = requested_child {
        let Some(target) = frames.get(fid) else {
            let err_json = format!(r#"{{"error":"{FRAME_NOT_FOUND_MESSAGE}"}}"#);
            events(WebEvent::EvalResult {
                reply,
                value: Ok(err_json),
            });
            return;
        };
        let prefix = format!("{fid}:");
        let script = agent_snapshot_script_for_frame(mode, ref_id.as_deref(), max_chars, &prefix);
        eval_agent_str(
            webview,
            &target.frame_id,
            target.session_id.as_deref(),
            script,
            false,
            max_units,
            move |value| {
                events(WebEvent::EvalResult { reply, value });
            },
        );
        return;
    }

    // 2. Discover main + child frames, then evaluate main (and children when full-tab snapshot).
    let wv = webview.clone();
    let main_only = frame.as_deref() == Some("main") || ref_id.is_some();
    discover_frames(webview, frames, move |found| {
        let Some((main_id, children)) = found else {
            events(WebEvent::EvalResult {
                reply,
                value: Err("Page.getFrameTree failed".to_owned()),
            });
            return;
        };

        let main_script = agent_snapshot_script_for_frame(mode, ref_id.as_deref(), max_chars, "");
        if main_only || children.is_empty() {
            eval_agent_str(
                &wv,
                &main_id,
                None,
                main_script,
                false,
                max_units,
                move |value| {
                    events(WebEvent::EvalResult { reply, value });
                },
            );
            return;
        }

        struct SnapCollector {
            remaining: usize,
            main: Option<Result<String, String>>,
            children: Vec<(String, Option<String>)>,
            events: Events,
            reply: ReplyId,
        }

        impl SnapCollector {
            fn maybe_finish(&mut self) {
                if self.remaining > 0 {
                    return;
                }
                let value = match self.main.take() {
                    Some(Ok(main_json)) => {
                        let mut frames_buf = String::from("[");
                        let mut first = true;
                        for (fid, child_opt) in &self.children {
                            if let Some(child_json) = child_opt
                                && child_json.starts_with('{')
                                && !child_json.contains(r#""error":"#)
                            {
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
                        frames_buf.push(']');
                        Ok(format!(r#"{{"main":{main_json},"frames":{frames_buf}}}"#))
                    }
                    Some(Err(e)) => Err(e),
                    None => Err("missing main frame snapshot".to_owned()),
                };
                (self.events)(WebEvent::EvalResult {
                    reply: self.reply,
                    value,
                });
            }
        }

        let collector = Rc::new(RefCell::new(SnapCollector {
            remaining: 1 + children.len(),
            main: None,
            children: children
                .iter()
                .map(|(fid, _)| (fid.clone(), None))
                .collect(),
            events,
            reply,
        }));

        let c_main = Rc::clone(&collector);
        eval_agent_str(
            &wv,
            &main_id,
            None,
            main_script,
            false,
            max_units,
            move |res| {
                if let Ok(mut c) = c_main.try_borrow_mut() {
                    c.main = Some(res);
                    c.remaining = c.remaining.saturating_sub(1);
                    c.maybe_finish();
                }
            },
        );

        for (idx, (fid, target)) in children.into_iter().enumerate() {
            let prefix = format!("{fid}:");
            let child_script = agent_snapshot_script_for_frame(mode, None, max_chars, &prefix);
            let c_child = Rc::clone(&collector);
            eval_agent_str(
                &wv,
                &target.frame_id,
                target.session_id.as_deref(),
                child_script,
                false,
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
    });
}

/// Returns whether `action` on `ref_id` is eligible for trusted CDP `Input.*` dispatch.
pub(crate) fn can_use_cdp_input(action: AgentAction, ref_id: &str) -> bool {
    if ref_id.contains(':') {
        return false;
    }
    matches!(
        action,
        AgentAction::Click | AgentAction::Dblclick | AgentAction::Hover | AgentAction::Press
    )
}

/// Parsed CDP `Input.dispatchKeyEvent` chord.
#[derive(Debug, PartialEq, Eq)]
struct CdpKeyChord {
    key: String,
    code: String,
    windows_vk: i64,
    text: Option<String>,
    /// CDP modifier bitmask: Alt=1, Control=2, Meta=4, Shift=8.
    modifiers: i64,
}

/// Parses a Playwright-style key chord into CDP `Input.dispatchKeyEvent` parameters.
fn parse_cdp_key_chord(spec: &str) -> Option<CdpKeyChord> {
    let parts: Vec<&str> = spec.split('+').filter(|p| !p.is_empty()).collect();
    let (&key_part, mod_parts) = parts.split_last()?;
    let mut modifiers = 0_i64;
    for m in mod_parts {
        match m.to_ascii_lowercase().as_str() {
            "alt" | "option" => modifiers |= 1,
            "control" | "ctrl" => modifiers |= 2,
            "meta" | "cmd" | "command" => modifiers |= 4,
            "shift" => modifiers |= 8,
            _ => return None,
        }
    }

    let (key, code, vk, text): (&str, String, i64, Option<String>) = match key_part {
        "Enter" | "Return" => ("Enter", "Enter".to_owned(), 13, Some("\r".to_owned())),
        "Tab" => ("Tab", "Tab".to_owned(), 9, None),
        "Space" | " " => (" ", "Space".to_owned(), 32, Some(" ".to_owned())),
        "Backspace" => ("Backspace", "Backspace".to_owned(), 8, None),
        "Escape" | "Esc" => ("Escape", "Escape".to_owned(), 27, None),
        "Delete" => ("Delete", "Delete".to_owned(), 46, None),
        "ArrowLeft" => ("ArrowLeft", "ArrowLeft".to_owned(), 37, None),
        "ArrowUp" => ("ArrowUp", "ArrowUp".to_owned(), 38, None),
        "ArrowRight" => ("ArrowRight", "ArrowRight".to_owned(), 39, None),
        "ArrowDown" => ("ArrowDown", "ArrowDown".to_owned(), 40, None),
        "Home" => ("Home", "Home".to_owned(), 36, None),
        "End" => ("End", "End".to_owned(), 35, None),
        "PageUp" => ("PageUp", "PageUp".to_owned(), 33, None),
        "PageDown" => ("PageDown", "PageDown".to_owned(), 34, None),
        single if single.chars().count() == 1 => {
            let ch = single.chars().next()?;
            if !ch.is_ascii_graphic() {
                return None;
            }
            if ch.is_ascii_uppercase() {
                modifiers |= 8;
            }
            let vk = i64::from(u8::try_from(ch.to_ascii_uppercase()).ok()?);
            let code = if ch.is_ascii_alphabetic() {
                format!("Key{}", ch.to_ascii_uppercase())
            } else if ch.is_ascii_digit() {
                format!("Digit{ch}")
            } else {
                String::new()
            };
            let text_opt = if (modifiers & (1 | 2 | 4)) == 0 {
                Some(ch.to_string())
            } else {
                None
            };
            return Some(CdpKeyChord {
                key: ch.to_string(),
                code,
                windows_vk: vk,
                text: text_opt,
                modifiers,
            });
        }
        _ => return None,
    };

    Some(CdpKeyChord {
        key: key.to_owned(),
        code,
        windows_vk: vk,
        text,
        modifiers,
    })
}

/// Can `action` (with these keys) follow a link, press a button or run what a page does on a choice?
fn may_move_the_page(action: AgentAction, keys: Option<&str>) -> bool {
    match action {
        AgentAction::Click | AgentAction::Dblclick | AgentAction::Select | AgentAction::Check => {
            true
        }
        AgentAction::Press => keys
            .and_then(parse_cdp_key_chord)
            .is_some_and(|chord| matches!(chord.key.as_str(), "Enter" | " ")),
        _ => false,
    }
}

/// How an action's answer is made, from what was true before it.
struct ActEnd {
    /// Can it change the tab's address (`may_move_the_page`)?
    may_move: bool,
    /// The tab's address.
    before: Option<String>,
    /// How often the tab had started for another page.
    starts: u32,
    /// How many documents it had begun to show.
    documents: u32,
    max_chars: usize,
    reply: ReplyId,
    max_units: usize,
}

/// The action is done (`act_json`): the page is read, once it has had time to move.
fn finish_act_with_snapshot(
    webview: ICoreWebView2,
    frames: AgentFrames,
    end: ActEnd,
    act_json: String,
    events: Events,
) {
    wait_for_a_move(webview, frames, end, act_json, Instant::now(), events);
}

fn tab_address(webview: &ICoreWebView2) -> Option<String> {
    view::read_source_url(webview).map(|url| url.as_str().to_owned())
}

/// Reads the page when the tab shows another address or document, when `MOVE_LIMIT` went by and it is not
/// on its way anywhere, or after `LEAVE_LIMIT`. By the clock: Windows may bring the timers of a
/// program that is not in front much later than asked. A page that draws itself changes its address a
/// moment after the click; a link's page comes when its server answers.
fn wait_for_a_move(
    webview: ICoreWebView2,
    frames: AgentFrames,
    end: ActEnd,
    act_json: String,
    since: Instant,
    events: Events,
) {
    let moved = tab_address(&webview) != end.before || frames.documents.get() != end.documents;
    let leaving = frames.is_leaving(end.starts);
    let limit = match (end.may_move, leaving) {
        (false, _) => Duration::ZERO,
        (true, false) => MOVE_LIMIT,
        (true, true) => LEAVE_LIMIT,
    };
    if moved || since.elapsed() >= limit || frames.is_stopped(end.reply) {
        let act = say_where_the_tab_went(act_json, &end, moved, frames.leaving.get().1);
        read_after_act(webview, frames, end, act, true, events);
        return;
    }
    crate::later::run_in(MOVE_LOOK_MS, move || {
        wait_for_a_move(webview, frames, end, act_json, since, events);
    });
}

/// `act_json` with the tab's own address of before the action (a frame knows only its own).
fn say_where_the_tab_went(act_json: String, end: &ActEnd, moved: bool, leaving: bool) -> String {
    let Ok(Value::Object(mut act)) = serde_json::from_str::<Value>(&act_json) else {
        return act_json;
    };
    let said = act.get("navigated").and_then(Value::as_bool) == Some(true);
    act.insert("navigated".to_owned(), json!(said || moved));
    act.insert("url_before".to_owned(), json!(end.before));
    act.insert("loading".to_owned(), json!(leaving));
    Value::Object(act).to_string()
}

/// Reads the page and answers. The action is done, so a page that was replaced while it was read is
/// read `again`, and an answer without the page says that the action was done.
fn read_after_act(
    webview: ICoreWebView2,
    frames: AgentFrames,
    end: ActEnd,
    act_json: String,
    again: bool,
    events: Events,
) {
    let request = SnapshotRequest {
        mode: SnapshotMode::Interactive,
        ref_id: None,
        frame: None,
        max_chars: end.max_chars,
        reply: end.reply,
        max_units: end.max_units,
    };
    let wv = webview.clone();
    let of_tab = frames.clone();
    let rest = RefCell::new(Some((end, act_json)));
    let read: Events = Rc::new(move |ev| {
        let WebEvent::EvalResult { value, .. } = ev else {
            return;
        };
        let Some((end, act_json)) = rest.borrow_mut().take() else {
            return;
        };
        let value = match value {
            Ok(snapshot) => Ok(format!(r#"{{"act":{act_json},"snapshot":{snapshot}}}"#)),
            Err(_) if again => {
                let (wv, frames, events) = (wv.clone(), of_tab.clone(), Rc::clone(&events));
                crate::later::run_in(MOVE_LOOK_MS, move || {
                    read_after_act(wv, frames, end, act_json, false, events);
                });
                return;
            }
            Err(e) => Err(format!("{ACT_UNREAD_PREFIX}{e}")),
        };
        events(WebEvent::EvalResult {
            reply: end.reply,
            value,
        });
    });
    snapshot_tab(&webview, &frames, request, read);
}

fn dispatch_cdp_sequence(
    webview: ICoreWebView2,
    mut steps: Vec<(&'static str, Value)>,
    on_done: impl FnOnce() + 'static,
) {
    if steps.is_empty() {
        on_done();
        return;
    }
    let (method, params) = steps.remove(0);
    let wv_next = webview.clone();
    if !steps.is_empty() && is_mouse_move(&params) {
        // Chromium answers a move at the page's next frame, and a hidden page makes none: waiting
        // costs its 5 s time limit. The press that follows delivers the move first, in order.
        cdp::call(&webview, method, &params, |_| {});
        dispatch_cdp_sequence(wv_next, steps, on_done);
        return;
    }
    cdp::call(&webview, method, &params, move |_| {
        dispatch_cdp_sequence(wv_next, steps, on_done);
    });
}

fn is_mouse_move(params: &Value) -> bool {
    params.get("type").and_then(Value::as_str) == Some("mouseMoved")
}

type AfterDraw = Box<dyn FnOnce(bool)>;

/// How long an action waits for the tab to show another address, and how often it looks.
const MOVE_LIMIT: Duration = Duration::from_millis(250);
const MOVE_LOOK_MS: u32 = 40;
/// The same, for a tab that is on its way to another page.
const LEAVE_LIMIT: Duration = Duration::from_secs(4);

/// How long an action waits for a page to be drawn.
const DRAW_LIMIT_MS: u32 = 1_500;

/// Draws a page that is not on screen, by taking a picture nobody keeps, then runs `then(drawn)`.
/// Unlike showing the page, this does not tell it that it became visible. A page with nothing new
/// to draw answers only when something changes, hence the limit.
fn draw_page(webview: &ICoreWebView2, then: impl FnOnce(bool) + 'static) {
    let then: Rc<RefCell<Option<AfterDraw>>> = Rc::new(RefCell::new(Some(Box::new(then))));
    let late = Rc::clone(&then);
    crate::later::run_in(DRAW_LIMIT_MS, move || {
        let then = late.borrow_mut().take();
        if let Some(then) = then {
            then(false);
        }
    });
    let params = json!({ "format": "jpeg", "quality": 1 });
    cdp::call(webview, "Page.captureScreenshot", &params, move |answer| {
        let then = then.borrow_mut().take();
        if let Some(then) = then {
            then(answer.is_some());
        }
    });
}

/// Sends `steps` to a page that is not on screen. Chromium drops input to a document it has never
/// drawn (and still answers that it was sent), so `document` is drawn first, once. A hover is one
/// move, which arrives at the page's next frame, so a second picture makes that frame.
fn dispatch_off_screen(
    webview: ICoreWebView2,
    frames: &AgentFrames,
    reply: ReplyId,
    document: String,
    action: AgentAction,
    steps: Vec<(&'static str, Value)>,
    on_done: impl FnOnce() + 'static,
) {
    let wv_input = webview.clone();
    let stops = frames.clone();
    let input = move || {
        if stops.is_stopped(reply) {
            return;
        }
        if action != AgentAction::Hover {
            dispatch_cdp_sequence(wv_input, steps, on_done);
            return;
        }
        for (method, params) in &steps {
            cdp::call(&wv_input, method, params, |_| {});
        }
        draw_page(&wv_input, move |_| on_done());
    };
    if frames.is_drawn(&document) {
        input();
        return;
    }
    let frames = frames.clone();
    draw_page(&webview, move |drawn| {
        if drawn {
            frames.set_drawn(document);
        }
        input();
    });
}

fn build_cdp_mouse_steps(action: AgentAction, x: f64, y: f64) -> Vec<(&'static str, Value)> {
    match action {
        AgentAction::Click => vec![
            (
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": x, "y": y }),
            ),
            (
                "Input.dispatchMouseEvent",
                json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
            ),
            (
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
            ),
        ],
        AgentAction::Dblclick => vec![
            (
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": x, "y": y }),
            ),
            (
                "Input.dispatchMouseEvent",
                json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
            ),
            (
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
            ),
            (
                "Input.dispatchMouseEvent",
                json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 2 }),
            ),
            (
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 2 }),
            ),
        ],
        AgentAction::Hover => vec![(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseMoved", "x": x, "y": y }),
        )],
        _ => Vec::new(),
    }
}

fn build_cdp_key_steps(chord: &CdpKeyChord) -> Vec<(&'static str, Value)> {
    let mut steps = vec![(
        "Input.dispatchKeyEvent",
        json!({
            "type": "rawKeyDown",
            "key": chord.key,
            "code": chord.code,
            "windowsVirtualKeyCode": chord.windows_vk,
            "modifiers": chord.modifiers,
        }),
    )];
    if let Some(ref text) = chord.text {
        steps.push((
            "Input.dispatchKeyEvent",
            json!({
                "type": "char",
                "text": text,
                "unmodifiedText": text,
                "key": chord.key,
                "modifiers": chord.modifiers,
            }),
        ));
    }
    steps.push((
        "Input.dispatchKeyEvent",
        json!({
            "type": "keyUp",
            "key": chord.key,
            "code": chord.code,
            "windowsVirtualKeyCode": chord.windows_vk,
            "modifiers": chord.modifiers,
        }),
    ));
    steps
}

/// Walks a `FrameAim` from the frame of a click to the page (#156): each step's script runs in the
/// frame it names, and `run` is called only when nothing on the way is over the target.
struct FrameWalk {
    webview: ICoreWebView2,
    frames: AgentFrames,
    /// The CDP frame id of the page itself.
    main_id: String,
    max_units: usize,
    run: Box<dyn FnOnce()>,
    refuse: Box<dyn FnOnce(String)>,
}

impl FrameWalk {
    fn step(self, mut aim: FrameAim, step: FrameAimStep) {
        let (frame, script) = match step {
            FrameAimStep::Click => return (self.run)(),
            FrameAimStep::Refuse(error) => return (self.refuse)(error),
            FrameAimStep::Eval { frame, script } => (frame, script),
        };
        let target = match &frame {
            None => FrameTarget {
                frame_id: self.main_id.clone(),
                session_id: None,
            },
            Some(id) => match self.frames.get(id) {
                Some(target) => target,
                None => {
                    let next = aim.answer("");
                    return self.step(aim, next);
                }
            },
        };
        let (webview, max_units) = (self.webview.clone(), self.max_units);
        eval_agent_str(
            &webview,
            &target.frame_id,
            target.session_id.as_deref(),
            script,
            false,
            max_units,
            move |res| {
                let next = aim.answer(&res.unwrap_or_default());
                self.step(aim, next);
            },
        );
    }
}

/// Executes `Effect::AgentAct` on WebView2: uses CDP `Input.*` (`is_trusted: true`) for main-frame
/// `click`/`dblclick`/`hover`/`press`, falling back to isolated-world JS (`is_trusted: false`) for
/// `fill`/`select`/`check`/`scroll`/`focus`, subframe refs, zero-area elements, or unknown keys.
/// `on_screen`: can the person see this page now?
pub(crate) fn act_on_tab(
    webview: &ICoreWebView2,
    frames: &AgentFrames,
    on_screen: bool,
    req: ActRequest,
    events: Events,
) {
    let reply = req.reply;
    let max_units = req.max_units;
    let end = ActEnd {
        may_move: may_move_the_page(req.action, req.keys.as_deref()),
        before: tab_address(webview),
        starts: frames.leaving.get().0,
        documents: frames.documents.get(),
        max_chars: req.max_chars,
        reply,
        max_units,
    };

    // Subframe ref (`f<M>:e<N>`) -> JS path in the tracked child frame.
    if let Some((fid, _)) = req.ref_id.split_once(':') {
        let Some(target) = frames.get(fid) else {
            let err_json = format!(r#"{{"error":"{FRAME_NOT_FOUND_MESSAGE}"}}"#);
            events(WebEvent::EvalResult {
                reply,
                value: Ok(err_json),
            });
            return;
        };
        let script = agent_act_script(
            &req.ref_id,
            req.action,
            req.value.as_deref(),
            req.keys.as_deref(),
            req.checked,
            Some(req.reply),
        );
        let wv = webview.clone();
        let frames_run = frames.clone();
        let events_run = Rc::clone(&events);
        let run = move || {
            let wv_after = wv.clone();
            let frames_after = frames_run.clone();
            eval_agent_str(
                &wv,
                &target.frame_id,
                target.session_id.as_deref(),
                script,
                true,
                max_units,
                move |res| match res {
                    Err(e) => events_run(WebEvent::EvalResult {
                        reply,
                        value: Err(e),
                    }),
                    Ok(act_json) => {
                        if act_json.contains(r#""error":"#) {
                            events_run(WebEvent::EvalResult {
                                reply,
                                value: Ok(act_json),
                            });
                            return;
                        }
                        finish_act_with_snapshot(wv_after, frames_after, end, act_json, events_run);
                    }
                },
            );
        };
        let ids = frames.list().into_iter().map(|(id, _)| id).collect();
        let Some((aim, step)) = FrameAim::start(&req.ref_id, req.action, ids) else {
            run();
            return;
        };
        let wv_aim = webview.clone();
        let frames_aim = frames.clone();
        cdp::call(webview, "Page.getFrameTree", &json!({}), move |tree_json| {
            let Some((main_id, _)) = tree_json.as_deref().and_then(cdp::collect_frame_tree) else {
                events(WebEvent::EvalResult {
                    reply,
                    value: Err("Page.getFrameTree failed".to_owned()),
                });
                return;
            };
            let walk = FrameWalk {
                webview: wv_aim,
                frames: frames_aim,
                main_id,
                max_units,
                run: Box::new(run),
                refuse: Box::new(move |error| {
                    events(WebEvent::EvalResult {
                        reply,
                        value: Ok(error),
                    });
                }),
            };
            walk.step(aim, step);
        });
        return;
    }

    let wv = webview.clone();
    let frames_owned = frames.clone();
    let use_cdp = can_use_cdp_input(req.action, &req.ref_id);
    let locate_script = agent_act_locate_script(&req.ref_id, req.action, req.keys.as_deref());
    let js_script = agent_act_script(
        &req.ref_id,
        req.action,
        req.value.as_deref(),
        req.keys.as_deref(),
        req.checked,
        Some(req.reply),
    );
    let action = req.action;
    let keys_owned = req.keys;

    cdp::call(webview, "Page.getFrameTree", &json!({}), move |tree_json| {
        let Some((main_id, _)) = tree_json.as_deref().and_then(cdp::collect_frame_tree) else {
            events(WebEvent::EvalResult {
                reply,
                value: Err("Page.getFrameTree failed".to_owned()),
            });
            return;
        };

        let document = tree_json
            .as_deref()
            .and_then(cdp::main_loader_id)
            .unwrap_or_default();

        if !use_cdp {
            let wv_after = wv.clone();
            let frames_after = frames_owned.clone();
            eval_agent_str(
                &wv,
                &main_id,
                None,
                js_script,
                true,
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
                        finish_act_with_snapshot(wv_after, frames_after, end, act_json, events);
                    }
                },
            );
            return;
        }

        let wv_loc = wv.clone();
        let main_for_fb = main_id.clone();
        eval_agent_str(
            &wv,
            &main_id,
            None,
            locate_script,
            false,
            max_units,
            move |res| match res {
                Err(e) => events(WebEvent::EvalResult {
                    reply,
                    value: Err(e),
                }),
                Ok(raw) => match parse_agent_act_locate(&raw) {
                    LocateOutcome::Error(err_json) => events(WebEvent::EvalResult {
                        reply,
                        value: Ok(err_json),
                    }),
                    LocateOutcome::Ready {
                        x,
                        y,
                        summary,
                        url_before,
                    } => {
                        let steps = match action {
                            AgentAction::Press => keys_owned
                                .as_deref()
                                .and_then(parse_cdp_key_chord)
                                .map(|c| build_cdp_key_steps(&c))
                                .unwrap_or_default(),
                            _ => build_cdp_mouse_steps(action, x, y),
                        };
                        if frames_owned.is_stopped(reply) {
                            return;
                        }
                        if !steps.is_empty() {
                            let wv_done = wv_loc.clone();
                            let frames_draw = frames_owned.clone();
                            let on_done = move || {
                                let act_json =
                                    format_agent_act_result(&summary, true, false, &url_before);
                                finish_act_with_snapshot(
                                    wv_done,
                                    frames_owned,
                                    end,
                                    act_json,
                                    events,
                                );
                            };
                            if on_screen {
                                dispatch_cdp_sequence(wv_loc, steps, on_done);
                            } else {
                                dispatch_off_screen(
                                    wv_loc,
                                    &frames_draw,
                                    reply,
                                    document,
                                    action,
                                    steps,
                                    on_done,
                                );
                            }
                            return;
                        }
                        let wv_fb = wv_loc.clone();
                        eval_agent_str(
                            &wv_loc,
                            &main_for_fb,
                            None,
                            js_script,
                            true,
                            max_units,
                            move |fb_res| match fb_res {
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
                                    finish_act_with_snapshot(
                                        wv_fb,
                                        frames_owned,
                                        end,
                                        act_json,
                                        events,
                                    );
                                }
                            },
                        );
                    }
                    LocateOutcome::Fallback => {
                        let wv_fb = wv_loc.clone();
                        eval_agent_str(
                            &wv_loc,
                            &main_for_fb,
                            None,
                            js_script,
                            true,
                            max_units,
                            move |fb_res| match fb_res {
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
                                    finish_act_with_snapshot(
                                        wv_fb,
                                        frames_owned,
                                        end,
                                        act_json,
                                        events,
                                    );
                                }
                            },
                        );
                    }
                },
            },
        );
    });
}

/// Executes `Effect::AgentFillForm` on WebView2 and chains a post-action snapshot.
pub(crate) fn fill_form_on_tab(
    webview: &ICoreWebView2,
    frames: &AgentFrames,
    req: FillFormRequest,
    events: Events,
) {
    let reply = req.reply;
    let max_chars = req.max_chars;
    let max_units = req.max_units;
    let script = agent_fill_form_script(&req.fields, Some(req.reply));

    let frame_prefix = req
        .fields
        .first()
        .and_then(|(r, _)| r.split_once(':').map(|(f, _)| f));
    let target_child = if let Some(fid) = frame_prefix
        && req
            .fields
            .iter()
            .all(|(r, _)| r.split_once(':').map(|(f, _)| f) == Some(fid))
    {
        match frames.get(fid) {
            Some(t) => Some(t),
            None => {
                let err_json = format!(r#"{{"error":"{FRAME_NOT_FOUND_MESSAGE}"}}"#);
                events(WebEvent::EvalResult {
                    reply,
                    value: Ok(err_json),
                });
                return;
            }
        }
    } else {
        None
    };

    let finish_fill = move |wv_after: ICoreWebView2,
                            frames_after: AgentFrames,
                            res: Result<String, String>,
                            events: Events| match res {
        Err(e) => events(WebEvent::EvalResult {
            reply,
            value: Err(e),
        }),
        Ok(fill_json) => {
            if fill_json.contains(r#""error":"#) && !fill_json.contains(r#""results":"#) {
                events(WebEvent::EvalResult {
                    reply,
                    value: Ok(fill_json),
                });
                return;
            }
            let outer = Rc::clone(&events);
            let combined: Events = Rc::new(move |ev| {
                if let WebEvent::EvalResult { value, .. } = ev {
                    let wrapped = value.map(|snap_json| {
                        format!(r#"{{"fill":{fill_json},"snapshot":{snap_json}}}"#)
                    });
                    outer(WebEvent::EvalResult {
                        reply,
                        value: wrapped,
                    });
                }
            });
            snapshot_tab(
                &wv_after,
                &frames_after,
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
    };

    if let Some(target) = target_child {
        let wv_after = webview.clone();
        let frames_after = frames.clone();
        eval_agent_str(
            webview,
            &target.frame_id,
            target.session_id.as_deref(),
            script,
            true,
            max_units,
            move |res| finish_fill(wv_after, frames_after, res, events),
        );
        return;
    }

    let wv = webview.clone();
    let frames_owned = frames.clone();
    cdp::call(webview, "Page.getFrameTree", &json!({}), move |tree_json| {
        let Some((main_id, _)) = tree_json.as_deref().and_then(cdp::collect_frame_tree) else {
            events(WebEvent::EvalResult {
                reply,
                value: Err("Page.getFrameTree failed".to_owned()),
            });
            return;
        };
        let wv_after = wv.clone();
        eval_agent_str(&wv, &main_id, None, script, true, max_units, move |res| {
            finish_fill(wv_after, frames_owned, res, events);
        });
    });
}

/// Executes `Effect::AgentCancel`: the call of `reply` sends no more input, and its script, in
/// whichever frame, does nothing more.
pub(crate) fn cancel_on_tab(webview: &ICoreWebView2, frames: &AgentFrames, reply: ReplyId) {
    frames.stop(reply);
    let stop = move |webview: &ICoreWebView2, frame_id: &str, session_id: Option<&str>| {
        eval_agent_str(
            webview,
            frame_id,
            session_id,
            agent_cancel_script(reply),
            false,
            16,
            |_| {},
        );
    };
    for (_, frame) in frames.list() {
        stop(webview, &frame.frame_id, frame.session_id.as_deref());
    }
    let wv = webview.clone();
    cdp::call(webview, "Page.getFrameTree", &json!({}), move |tree| {
        if let Some((main_id, _)) = tree.as_deref().and_then(cdp::collect_frame_tree) {
            stop(&wv, &main_id, None);
        }
    });
}

/// Executes `Effect::AgentElementFacts` on WebView2 (ADR-010 decision 5, MCP 3e-i): the macOS
/// twin's `agent_facts.js`, by CDP `Runtime.evaluate` in the isolated world `"Emblem"` of the frame
/// that holds the refs (`facts_frame`: a tracked child frame, else the main frame), answering
/// `WebEvent::EvalResult`. It reads the elements and changes nothing.
pub(crate) fn facts_on_tab(
    webview: &ICoreWebView2,
    frames: &AgentFrames,
    req: FactsRequest,
    events: Events,
) {
    let reply = req.reply;
    let max_units = req.max_units;
    let script = agent_facts_script(&req.refs);
    let done =
        move |res: Result<String, String>| events(WebEvent::EvalResult { reply, value: res });
    if let Some(fid) = facts_frame(&req.refs) {
        match frames.get(fid) {
            Some(target) => eval_agent_str(
                webview,
                &target.frame_id,
                target.session_id.as_deref(),
                script,
                false,
                max_units,
                done,
            ),
            None => done(Ok(format!(r#"{{"error":"{FRAME_NOT_FOUND_MESSAGE}"}}"#))),
        }
        return;
    }
    let wv = webview.clone();
    cdp::call(webview, "Page.getFrameTree", &json!({}), move |tree_json| {
        let Some((main_id, _)) = tree_json.as_deref().and_then(cdp::collect_frame_tree) else {
            done(Err("Page.getFrameTree failed".to_owned()));
            return;
        };
        eval_agent_str(&wv, &main_id, None, script, false, max_units, done);
    });
}

/// Builds an async IIFE wrapping `agent_wait_for_body()` with JSON-serialized arguments for CDP
/// `Runtime.evaluate { awaitPromise: true }`.
pub(crate) fn build_wait_for_expression(
    condition: AgentWaitCondition,
    value: Option<&str>,
    timeout_ms: u64,
) -> String {
    let cond_json = serde_json::json!(condition.as_str());
    let val_json = serde_json::json!(value.unwrap_or(""));
    let body = agent_wait_for_body();
    format!(
        "(async (condition, value, timeoutMs) => {{\n{body}\n}})({cond_json}, {val_json}, {timeout_ms})"
    )
}

/// Executes `Effect::AgentWaitFor` on WebView2 via CDP `Runtime.evaluate { awaitPromise: true }`.
pub(crate) fn wait_for_on_tab(
    webview: &ICoreWebView2,
    frames: &AgentFrames,
    req: WaitForRequest,
    events: Events,
) {
    let reply = req.reply;
    let max_units = req.max_units;
    let expr = build_wait_for_expression(req.condition, req.value.as_deref(), req.timeout_ms);

    if matches!(
        req.condition,
        AgentWaitCondition::RefVisible | AgentWaitCondition::RefGone
    ) && let Some(rid) = req.value.as_deref()
        && let Some((fid, _)) = rid.split_once(':')
    {
        let Some(target) = frames.get(fid) else {
            let err_json = format!(r#"{{"error":"{FRAME_NOT_FOUND_MESSAGE}"}}"#);
            events(WebEvent::EvalResult {
                reply,
                value: Ok(err_json),
            });
            return;
        };
        eval_agent_str(
            webview,
            &target.frame_id,
            target.session_id.as_deref(),
            expr,
            true,
            max_units,
            move |value| events(WebEvent::EvalResult { reply, value }),
        );
        return;
    }

    let wv = webview.clone();
    cdp::call(webview, "Page.getFrameTree", &json!({}), move |tree_json| {
        let Some((main_id, _)) = tree_json.as_deref().and_then(cdp::collect_frame_tree) else {
            events(WebEvent::EvalResult {
                reply,
                value: Err("Page.getFrameTree failed".to_owned()),
            });
            return;
        };
        eval_agent_str(&wv, &main_id, None, expr, true, max_units, move |value| {
            events(WebEvent::EvalResult { reply, value });
        });
    });
}

/// Executes `Effect::AgentFindRefs` on WebView2 across main + tracked child frames.
pub(crate) fn find_refs_on_tab(
    webview: &ICoreWebView2,
    frames: &AgentFrames,
    req: FindRefsRequest,
    events: Events,
) {
    let FindRefsRequest {
        query,
        max_results,
        reply,
        max_units,
    } = req;
    let script = agent_find_refs_script(&query, max_results, "");
    let wv = webview.clone();

    // The frames of the page as it is now, not of the last snapshot.
    discover_frames(webview, frames, move |found| {
        let Some((main_id, children)) = found else {
            events(WebEvent::EvalResult {
                reply,
                value: Err("Page.getFrameTree failed".to_owned()),
            });
            return;
        };

        if children.is_empty() {
            eval_agent_str(
                &wv,
                &main_id,
                None,
                script,
                false,
                max_units,
                move |value| {
                    events(WebEvent::EvalResult { reply, value });
                },
            );
            return;
        }

        struct FindCollector {
            remaining: usize,
            main: Option<Result<String, String>>,
            children: Vec<Option<String>>,
            events: Events,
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
        eval_agent_str(&wv, &main_id, None, script, false, max_units, move |res| {
            if let Ok(mut c) = c_main.try_borrow_mut() {
                c.main = Some(res);
                c.remaining = c.remaining.saturating_sub(1);
                c.maybe_finish();
            }
        });

        for (idx, (fid, target)) in children.into_iter().enumerate() {
            let c_child = Rc::clone(&collector);
            eval_agent_str(
                &wv,
                &target.frame_id,
                target.session_id.as_deref(),
                agent_find_refs_script(&query, max_results, &format!("{fid}:")),
                false,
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
    });
}

/// Executes `Effect::AgentScreenshot` on WebView2: reads bounding rects in `"Emblem"` (read-only),
/// captures PNG bytes via `CapturePreview`, composites host-drawn marks / crops in Rust, and
/// writes the PNG atomically.
pub(crate) fn screenshot_with_marks(
    webview: &ICoreWebView2,
    profile_dir: PathBuf,
    req: AgentScreenshotRequest,
    events: Events,
) {
    let reply = req.reply;
    if !snapshot::is_safe_screenshot_name(&req.name) {
        events(WebEvent::ScreenshotDone { reply, ok: false });
        return;
    }
    let script = agent_marks_script(req.marks, req.ref_id.as_deref());
    let want_marks = req.marks;
    let name = req.name;
    let wv = webview.clone();

    cdp::call(webview, "Page.getFrameTree", &json!({}), move |tree_json| {
        let Some((main_id, _)) = tree_json.as_deref().and_then(cdp::collect_frame_tree) else {
            events(WebEvent::ScreenshotDone { reply, ok: false });
            return;
        };
        let wv_snap = wv.clone();
        eval_agent_str(
            &wv,
            &main_id,
            None,
            script,
            false,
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
                view::capture_png_bytes(&wv_snap, move |png_opt| {
                    let final_png = png_opt.and_then(|mut png| {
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
                        snapshot::write_screenshot(&profile_dir, &name, &png).is_ok()
                    });
                    events(WebEvent::ScreenshotDone { reply, ok });
                });
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdp_input_eligibility_matches_main_frame_pointer_and_key_actions() {
        assert!(can_use_cdp_input(AgentAction::Click, "e1"));
        assert!(can_use_cdp_input(AgentAction::Dblclick, "e2"));
        assert!(can_use_cdp_input(AgentAction::Hover, "e3"));
        assert!(can_use_cdp_input(AgentAction::Press, "e4"));
        assert!(!can_use_cdp_input(AgentAction::Click, "f1:e1"));
        assert!(!can_use_cdp_input(AgentAction::Fill, "e1"));
        assert!(!can_use_cdp_input(AgentAction::Select, "e1"));
    }

    #[test]
    fn a_document_is_drawn_once_and_the_next_one_again() {
        let frames = AgentFrames::default();
        assert!(!frames.is_drawn("L1"));
        frames.set_drawn("L1".to_owned());
        assert!(frames.is_drawn("L1"));
        assert!(!frames.is_drawn("L2"));
    }

    #[test]
    fn parses_cdp_key_chords_and_modifiers() {
        let enter = parse_cdp_key_chord("Enter").expect("Enter");
        assert_eq!(enter.windows_vk, 13);
        assert_eq!(enter.modifiers, 0);
        assert_eq!(enter.text.as_deref(), Some("\r"));

        let ctrl_a = parse_cdp_key_chord("Control+a").expect("Control+a");
        assert_eq!(ctrl_a.modifiers, 2);
        assert_eq!(ctrl_a.code, "KeyA");
        assert_eq!(ctrl_a.text, None);

        let shift_tab = parse_cdp_key_chord("Shift+Tab").expect("Shift+Tab");
        assert_eq!(shift_tab.modifiers, 8);
        assert_eq!(shift_tab.windows_vk, 9);

        assert!(parse_cdp_key_chord("").is_none());
        assert!(parse_cdp_key_chord("NotAKey").is_none());
    }

    #[test]
    fn parse_oopif_targets_keeps_only_the_frames_of_this_tab() {
        let raw = json!({
            "targetInfos": [
                { "targetId": "deep", "type": "iframe", "parentId": "b", "parentFrameId": "in-b" },
                { "targetId": "page", "type": "page" },
                { "targetId": "same", "type": "iframe", "parentFrameId": "page" },
                { "targetId": "a", "type": "iframe", "parentFrameId": "same" },
                { "targetId": "b", "type": "iframe", "parentId": "page", "parentFrameId": "page" },
                { "targetId": "other-page", "type": "page" },
                { "targetId": "x", "type": "iframe", "parentId": "other-page" },
                { "targetId": "in-x", "type": "iframe", "parentId": "x" },
                { "targetId": "nameless", "type": "iframe" },
                { "targetId": "worker", "type": "worker", "parentId": "page" }
            ]
        })
        .to_string();
        let own = ["same".to_owned(), "page".to_owned()];
        assert_eq!(parse_oopif_targets(&raw, &own, 10), ["a", "b", "deep"]);
        assert_eq!(parse_oopif_targets(&raw, &own, 2), ["a", "b"]);
        assert!(parse_oopif_targets(&raw, &["blank".to_owned()], 10).is_empty());
        assert!(parse_oopif_targets("{}", &own, 10).is_empty());
    }

    #[test]
    fn build_wait_for_expression_serializes_arguments_as_json() {
        let expr =
            build_wait_for_expression(AgentWaitCondition::Text, Some(r#"quote "here""#), 2_500);
        assert!(expr.starts_with("(async (condition, value, timeoutMs) => {"));
        assert!(expr.ends_with(r#"("text", "quote \"here\"", 2500)"#));
    }
}
