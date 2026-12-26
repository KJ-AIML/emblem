//! Asks a page that left the screen what it is in the middle of (#114, `Effect::AskLiveWork`): text
//! typed and not sent, a video it floats itself.
//!
//! WebView2 has no API for either, so every frame of the page is asked, once, by a script in an
//! isolated world: the frames of the page's own process (`Page.getFrameTree`) and those of another
//! site, which Chromium keeps in processes of their own (`Target.getTargets`, one session each, ended
//! after the answer; only those inside a frame of this page, since the list has every tab's). A frame answers with one of four fixed words. Nothing of the text leaves the
//! page, and nothing is written or logged.
//!
//! A page that cannot be asked is not known to be idle: after `TRIES` the answer is "it has text".

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;

use crate::cdp::{self, EvalInFrameRequest, MAX_FRAMES_PER_TAB};
use crate::later;

/// The isolated world the question runs in.
const WORLD_NAME: &str = "emblem-live-work";

/// How often a page is asked before it counts as holding something, and the pause between: a frame
/// that comes or goes while it is asked cannot answer.
const TRIES: u32 = 3;
const TRY_AGAIN_MS: u32 = 400;

/// The question. Its answer is `none`, `text`, `floats` or `both`.
///
/// Text counts when a text field's value is not the one the page came with, when the person changed
/// the field (`:user-valid`, `:user-invalid`: a page may write the typed value back as the field's
/// default, as React does), or when the field has the caret and is not empty (what was typed last is
/// not "changed" until the caret leaves). A rich editor with anything in it counts, since nothing
/// says who wrote it. Fields inside a closed shadow root cannot be seen.
const SCRIPT: &str = r#"(() => {
  const NOT_TEXT = ['hidden', 'button', 'submit', 'reset', 'image', 'checkbox', 'radio', 'range',
    'color', 'file'];
  const changed = (el) => {
    try { return el.matches(':user-valid, :user-invalid'); } catch (e) { return false; }
  };
  const field = (el, root) => el.value !== '' &&
    (el.value !== el.defaultValue || changed(el) || root.activeElement === el);
  const text = (root) => {
    for (const el of root.querySelectorAll('input, textarea')) {
      if ((el.localName === 'textarea' || !NOT_TEXT.includes(el.type)) && field(el, root)) {
        return true;
      }
    }
    for (const el of root.querySelectorAll('[contenteditable]')) {
      if (el.isContentEditable && el.textContent.trim() !== '') { return true; }
    }
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot && text(el.shadowRoot)) { return true; }
    }
    return false;
  };
  const typed = text(document) ||
    (document.designMode === 'on' && !!document.body && document.body.textContent.trim() !== '');
  const own = globalThis.documentPictureInPicture;
  const floats = !!document.pictureInPictureElement || !!(own && own.window);
  return typed ? (floats ? 'both' : 'text') : (floats ? 'floats' : 'none');
})()"#;

/// The longest word a frame may answer with.
const MAX_WORD_UNITS: usize = 8;

/// What a page said, all its frames together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Answer {
    pub(crate) text: bool,
    pub(crate) floats: bool,
}

/// One frame's word. `None` for anything that is not one.
fn parse_word(raw: &str) -> Option<Answer> {
    let (text, floats) = match cdp::extract_string_result(raw, MAX_WORD_UNITS)?.as_str() {
        "none" => (false, false),
        "text" => (true, false),
        "floats" => (false, true),
        "both" => (true, true),
        _ => return None,
    };
    Some(Answer { text, floats })
}

/// A frame with a process of its own, and the frame it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Apart {
    id: String,
    /// `None`: this WebView2 does not say.
    parent: Option<String>,
}

/// The frames of `targets` (a `Target.getTargets` reply) that have a process of their own. **It
/// lists those of every tab of the profile**, not only this page's: see `Round::claim`. `None` when
/// it is no such reply.
fn frames_apart(targets: &str) -> Option<Vec<Apart>> {
    let reply = serde_json::from_str::<Value>(targets).ok()?;
    let infos = reply.get("targetInfos")?.as_array()?;
    let text = |i: &Value, key: &str| i.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(
        infos
            .iter()
            .filter(|i| i.get("type").and_then(Value::as_str) == Some("iframe"))
            .filter_map(|i| {
                Some(Apart {
                    id: text(i, "targetId")?,
                    parent: text(i, "parentFrameId"),
                })
            })
            .collect(),
    )
}

type Done = Box<dyn FnOnce(Option<Answer>)>;

/// One round of questions: ends when nothing of it is on its way any more.
struct Round {
    webview: ICoreWebView2,
    /// Calls on their way.
    open: Cell<usize>,
    /// Frames asked.
    frames: Cell<usize>,
    /// Something could not be asked.
    unsure: Cell<bool>,
    answer: Cell<Answer>,
    /// Frames with a process of their own that are not known to be this page's.
    apart: RefCell<Vec<Apart>>,
    /// The sessions to end.
    sessions: RefCell<Vec<String>>,
    done: RefCell<Option<Done>>,
}

impl Round {
    /// One call: `then` gets its reply, `None` when it failed.
    fn call(
        self: &Rc<Self>,
        session: Option<&str>,
        method: &str,
        params: &Value,
        then: impl FnOnce(&Rc<Self>, Option<String>) + 'static,
    ) {
        self.open.set(self.open.get().saturating_add(1));
        let round = Rc::clone(self);
        cdp::call_for_session(&self.webview, session, method, params, move |reply| {
            then(&round, reply);
            round.close_one();
        });
    }

    fn close_one(&self) {
        self.open.set(self.open.get().saturating_sub(1));
        if self.open.get() > 0 {
            return;
        }
        let Some(done) = self.done.borrow_mut().take() else {
            return;
        };
        for session in self.sessions.take() {
            cdp::call(
                &self.webview,
                "Target.detachFromTarget",
                &json!({ "sessionId": session }),
                |_| {},
            );
        }
        let answer = self.answer.get();
        // One frame with text settles it, whatever the others could not say.
        done((!self.unsure.get() || answer.text).then_some(answer));
    }

    /// Asks every frame of the process behind `session` (the page's own without one). `then` hears
    /// which they were.
    fn ask_process(
        self: &Rc<Self>,
        session: Option<String>,
        then: impl FnOnce(&Rc<Self>, Vec<String>) + 'static,
    ) {
        let at = session.clone();
        self.call(
            session.as_deref(),
            "Page.getFrameTree",
            &json!({}),
            move |round, tree| {
                let Some((main, mut frames)) = tree.as_deref().and_then(cdp::collect_frame_tree)
                else {
                    return round.unsure.set(true);
                };
                frames.insert(0, main);
                for frame in &frames {
                    round.ask_frame(frame, at.as_deref());
                }
                then(round, frames);
            },
        );
    }

    fn ask_frame(self: &Rc<Self>, frame: &str, session: Option<&str>) {
        self.frames.set(self.frames.get().saturating_add(1));
        if self.frames.get() > MAX_FRAMES_PER_TAB {
            // More frames than are looked at: what is in the rest is not known.
            return self.unsure.set(true);
        }
        self.open.set(self.open.get().saturating_add(1));
        let round = Rc::clone(self);
        cdp::eval_in_frame(
            &self.webview,
            EvalInFrameRequest {
                frame_id: frame,
                session_id: session,
                world_name: WORLD_NAME,
                expression: SCRIPT.to_owned(),
                user_gesture: false,
                await_promise: false,
            },
            move |reply| {
                match reply.as_deref().and_then(parse_word) {
                    Some(said) => {
                        let so_far = round.answer.get();
                        round.answer.set(Answer {
                            text: so_far.text || said.text,
                            floats: so_far.floats || said.floats,
                        });
                    }
                    None => round.unsure.set(true),
                }
                round.close_one();
            },
        );
    }

    fn ask_frames_apart(self: &Rc<Self>, known: Vec<String>) {
        self.call(
            None,
            "Target.getTargets",
            &json!({}),
            move |round, reply| {
                let Some(apart) = reply.as_deref().and_then(frames_apart) else {
                    return round.unsure.set(true);
                };
                if apart.iter().any(|f| f.parent.is_none()) {
                    // It may be this page's or another tab's.
                    round.unsure.set(true);
                }
                round.apart.replace(apart);
                round.claim(&known);
            },
        );
    }

    /// `parents` are frames of this page: so are the frames in them. Another tab's are never asked.
    fn claim(self: &Rc<Self>, parents: &[String]) {
        let ours = |f: &Apart| f.parent.as_ref().is_some_and(|p| parents.contains(p));
        let mine: Vec<Apart> = self
            .apart
            .borrow_mut()
            .extract_if(.., |f| ours(f))
            .collect();
        for frame in mine {
            let params = json!({ "targetId": frame.id, "flatten": true });
            self.call(None, "Target.attachToTarget", &params, |round, reply| {
                let session = reply
                    .as_deref()
                    .and_then(|r| serde_json::from_str::<Value>(r).ok())
                    .and_then(|r| Some(r.get("sessionId")?.as_str()?.to_owned()));
                let Some(session) = session else {
                    return round.unsure.set(true);
                };
                round.sessions.borrow_mut().push(session.clone());
                round.ask_process(Some(session), |round, frames| round.claim(&frames));
            });
        }
    }
}

fn ask_once(webview: &ICoreWebView2, done: impl FnOnce(Option<Answer>) + 'static) {
    let round = Rc::new(Round {
        webview: webview.clone(),
        open: Cell::new(0),
        frames: Cell::new(0),
        unsure: Cell::new(false),
        answer: Cell::new(Answer::default()),
        apart: RefCell::default(),
        sessions: RefCell::default(),
        done: RefCell::new(Some(Box::new(done))),
    });
    round.ask_process(None, Round::ask_frames_apart);
}

/// Asks the page of `webview`, and again when it could not be asked. `done` gets `None` when it
/// never could; nothing at all when the page hangs.
pub(crate) fn ask(webview: &ICoreWebView2, done: impl FnOnce(Option<Answer>) + 'static) {
    ask_again(webview.clone(), TRIES, Box::new(done));
}

fn ask_again(webview: ICoreWebView2, tries: u32, done: Done) {
    let next = webview.clone();
    ask_once(&webview, move |answer| {
        let left = tries.saturating_sub(1);
        if answer.is_some() || left == 0 {
            return done(answer);
        }
        later::run_in(TRY_AGAIN_MS, move || ask_again(next, left, done));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(w: &str) -> String {
        json!({ "result": { "type": "string", "value": w } }).to_string()
    }

    #[test]
    fn a_frame_answers_with_one_of_four_words_and_nothing_else() {
        let yes_no = |w: &str| parse_word(&word(w)).map(|a| (a.text, a.floats));
        assert_eq!(yes_no("none"), Some((false, false)));
        assert_eq!(yes_no("text"), Some((true, false)));
        assert_eq!(yes_no("floats"), Some((false, true)));
        assert_eq!(yes_no("both"), Some((true, true)));
        for other in ["", "None", "my secret", "text "] {
            assert_eq!(yes_no(other), None, "{other}");
        }
        assert_eq!(parse_word("not json"), None);
        let threw = r#"{"result":{"type":"string","value":"none"},"exceptionDetails":{}}"#;
        assert_eq!(parse_word(threw), None);
    }

    #[test]
    fn frames_apart_come_with_the_frame_they_are_in() {
        let reply = json!({ "targetInfos": [
            { "targetId": "page", "type": "page" },
            { "targetId": "a", "type": "iframe", "parentFrameId": "page" },
            { "targetId": "b", "type": "iframe" },
            { "targetId": "w", "type": "worker" },
        ]})
        .to_string();
        let apart = |id: &str, parent: Option<&str>| Apart {
            id: id.to_owned(),
            parent: parent.map(str::to_owned),
        };
        assert_eq!(
            frames_apart(&reply),
            Some(vec![apart("a", Some("page")), apart("b", None)])
        );
        assert_eq!(frames_apart("{}"), None);
    }

    /// Nothing a page holds may come back in the answer: every way out of the script is one of the
    /// four words.
    #[test]
    fn the_script_returns_only_the_words() {
        assert_eq!(SCRIPT.matches("return typed ?").count(), 1);
        let last = SCRIPT.lines().rev().nth(1).unwrap_or_default();
        assert_eq!(
            last.trim(),
            "return typed ? (floats ? 'both' : 'text') : (floats ? 'floats' : 'none');"
        );
    }
}
