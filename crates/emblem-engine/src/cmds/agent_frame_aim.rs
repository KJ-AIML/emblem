//! May an agent's click inside a frame be made (#156)? The frame's own script sees only what is in
//! that frame, so a banner that the page draws over the whole frame is asked about in the page
//! around it, and so on up to the page itself.
//!
//! `FrameAim` is the walk, with no web engine in it: the two engine crates run the script each
//! `FrameAimStep::Eval` names, in the frame it names, and hand the answer back.

use serde::Deserialize;

use super::agent::{
    AGENT_ACT_JS, AgentAction, LocateOutcome, agent_act_locate_script, parse_agent_act_locate,
};

/// What to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameAimStep {
    /// Run `script` in the isolated world of `frame` (`None`: the page itself) and give the answer
    /// to `FrameAim::answer`.
    Eval {
        frame: Option<String>,
        script: String,
    },
    /// Nothing is in the way: run the click.
    Click,
    /// Do not click: this `{"error": "..."}` is the answer.
    Refuse(String),
}

/// Where a click inside a frame would land, in the frame `path` leads to.
#[derive(Debug, Clone, Deserialize)]
struct Point {
    x: f64,
    y: f64,
    /// The frame's place among its parent's frames, the parent's among its own, up to the page.
    #[serde(default)]
    path: Vec<i32>,
    #[serde(default)]
    width: f64,
    #[serde(default)]
    height: f64,
}

/// What the page around a frame answered.
#[derive(Debug, Deserialize)]
struct Around {
    #[serde(default)]
    other: bool,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    width: f64,
    #[serde(default)]
    height: f64,
    error: Option<String>,
}

#[derive(Debug, Clone)]
enum At {
    /// The frame's own script is aiming.
    Aiming,
    /// The page around the frame is asked. Which of the tab's frames that page is, is not known:
    /// `left` are the ones not asked yet.
    Around { point: Point, left: Vec<String> },
}

/// The walk for one click in one frame.
#[derive(Debug, Clone)]
pub struct FrameAim {
    action: AgentAction,
    frame: String,
    /// Every frame of the tab.
    frames: Vec<String>,
    at: At,
}

impl FrameAim {
    /// The walk for `action` on `ref_id` in a tab whose frames are `frames`, and its first step.
    /// `None` when there is nothing to ask: the ref is in the page itself, or the action is not a
    /// click.
    pub fn start(
        ref_id: &str,
        action: AgentAction,
        frames: Vec<String>,
    ) -> Option<(FrameAim, FrameAimStep)> {
        let (frame, _) = ref_id.split_once(':')?;
        if !matches!(
            action,
            AgentAction::Click | AgentAction::Dblclick | AgentAction::Check
        ) {
            return None;
        }
        let step = FrameAimStep::Eval {
            frame: Some(frame.to_owned()),
            script: agent_act_locate_script(ref_id, action, None),
        };
        let aim = FrameAim {
            action,
            frame: frame.to_owned(),
            frames,
            at: At::Aiming,
        };
        Some((aim, step))
    }

    /// The next step, given what the last script answered (`""` when it could not be run).
    pub fn answer(&mut self, raw: &str) -> FrameAimStep {
        match std::mem::replace(&mut self.at, At::Aiming) {
            At::Aiming => match parse_agent_act_locate(raw) {
                LocateOutcome::Error(error) => FrameAimStep::Refuse(error),
                // `check` on a real checkbox: it is set, not clicked at a point.
                LocateOutcome::Fallback if self.action == AgentAction::Check => FrameAimStep::Click,
                LocateOutcome::Fallback => cannot_check(),
                LocateOutcome::Ready { .. } => match serde_json::from_str::<Point>(raw) {
                    Ok(point) if !point.path.is_empty() => self.ask_around(point),
                    _ => cannot_check(),
                },
            },
            At::Around { point, left } => {
                let around = match serde_json::from_str::<Around>(raw) {
                    Ok(around) => around,
                    // One of the tab's frames that is gone: not the one looked for.
                    Err(_) if point.path.len() > 1 => return self.ask_next(point, left),
                    Err(_) => return cannot_check(),
                };
                if let Some(error) = around.error {
                    return FrameAimStep::Refuse(serde_json::json!({ "error": error }).to_string());
                }
                if around.other {
                    return self.ask_next(point, left);
                }
                if !around.ok {
                    return cannot_check();
                }
                let mut path = point.path;
                path.pop();
                if path.is_empty() {
                    return FrameAimStep::Click;
                }
                self.ask_around(Point {
                    x: around.x,
                    y: around.y,
                    path,
                    width: around.width,
                    height: around.height,
                })
            }
        }
    }

    /// Asks the page around the frame `point` is in.
    fn ask_around(&mut self, point: Point) -> FrameAimStep {
        if point.path.len() == 1 {
            let script = around_script(&point);
            self.at = At::Around {
                point,
                left: Vec::new(),
            };
            return FrameAimStep::Eval {
                frame: None,
                script,
            };
        }
        let left = self
            .frames
            .iter()
            .filter(|f| **f != self.frame)
            .cloned()
            .collect();
        self.ask_next(point, left)
    }

    /// Asks the next frame that may be the one around the frame `point` is in.
    fn ask_next(&mut self, point: Point, mut left: Vec<String>) -> FrameAimStep {
        let Some(frame) = left.pop() else {
            return cannot_check();
        };
        let script = around_script(&point);
        self.at = At::Around { point, left };
        FrameAimStep::Eval {
            frame: Some(frame),
            script,
        }
    }
}

/// The page around the frame did not answer, or was not found: no click (it might be covered).
fn cannot_check() -> FrameAimStep {
    FrameAimStep::Refuse(
        serde_json::json!({ "error": "not visible: the page around its frame cannot be checked" })
            .to_string(),
    )
}

fn around_script(point: &Point) -> String {
    let (index, page) = point
        .path
        .split_last()
        .map_or((-1, &[][..]), |(i, p)| (*i, p));
    let opts = serde_json::json!({
        "around": {
            "page": page,
            "index": index,
            "x": point.x,
            "y": point.y,
            "width": point.width,
            "height": point.height,
        }
    });
    format!("({AGENT_ACT_JS})({opts})")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn frame_of(step: &FrameAimStep) -> Option<Option<&str>> {
        match step {
            FrameAimStep::Eval { frame, .. } => Some(frame.as_deref()),
            _ => None,
        }
    }

    fn script_of(step: &FrameAimStep) -> &str {
        match step {
            FrameAimStep::Eval { script, .. } => script,
            _ => "",
        }
    }

    fn aimed(path: &str) -> String {
        format!(
            r#"{{"ok":true,"x":10,"y":20,"summary":"clicked","url_before":"","path":{path},"width":300,"height":200}}"#
        )
    }

    fn start(frames: &[&str]) -> FrameAim {
        let (aim, first) = FrameAim::start("f1:e2", AgentAction::Click, ids(frames)).unwrap();
        assert_eq!(frame_of(&first), Some(Some("f1")));
        aim
    }

    #[test]
    fn only_a_click_in_a_frame_is_walked() {
        let none = |r: &str, a| FrameAim::start(r, a, ids(&["f1"])).is_none();
        assert!(none("e2", AgentAction::Click));
        assert!(none("f1:e2", AgentAction::Fill));
        assert!(none("f1:e2", AgentAction::Hover));
        assert!(!none("f1:e2", AgentAction::Dblclick));
        assert!(!none("f1:e2", AgentAction::Check));
    }

    #[test]
    fn a_frame_in_the_page_asks_the_page_and_clicks() {
        let mut aim = start(&["f1", "f2"]);
        let step = aim.answer(&aimed("[3]"));
        assert_eq!(frame_of(&step), Some(None));
        let script = script_of(&step);
        assert!(script.contains(r#""index":3"#) && script.contains(r#""page":[]"#));
        assert_eq!(
            aim.answer(r#"{"ok":true,"x":110,"y":220}"#),
            FrameAimStep::Click
        );
    }

    #[test]
    fn what_covers_the_frame_stops_the_click() {
        let mut aim = start(&["f1"]);
        let _page = aim.answer(&aimed("[0]"));
        let step = aim.answer(r##"{"error":"obscured: div#banner"}"##);
        assert_eq!(
            step,
            FrameAimStep::Refuse(r##"{"error":"obscured: div#banner"}"##.to_owned())
        );
    }

    #[test]
    fn what_the_frame_itself_refuses_never_reaches_the_page() {
        let mut aim = start(&["f1"]);
        let step = aim.answer(r#"{"error":"obscured: div"}"#);
        assert!(matches!(step, FrameAimStep::Refuse(e) if e.contains("obscured")));
    }

    /// A frame in a frame: the frame around it is looked for among the others, then the page is
    /// asked with the point that frame gave.
    #[test]
    fn a_frame_in_a_frame_is_walked_to_the_page() {
        let mut aim = start(&["f1", "f2", "f3"]);
        let step = aim.answer(&aimed("[1,0]"));
        assert_eq!(frame_of(&step), Some(Some("f3")));
        let step = aim.answer(r#"{"other":true}"#);
        assert_eq!(frame_of(&step), Some(Some("f2")));
        let step = aim.answer(r#"{"ok":true,"x":44,"y":55}"#);
        assert_eq!(frame_of(&step), Some(None));
        let script = script_of(&step);
        assert!(script.contains(r#""index":1"#) && script.contains(r#""x":44.0"#));
        assert_eq!(
            aim.answer(r#"{"ok":true,"x":1,"y":2}"#),
            FrameAimStep::Click
        );
    }

    /// Anything not understood is a refusal: never a click that was not checked.
    #[test]
    fn what_cannot_be_checked_is_not_clicked() {
        let refused = |step: FrameAimStep| matches!(step, FrameAimStep::Refuse(e) if e.contains("cannot be checked"));
        // The frame around it is not one the tab knows.
        let mut aim = start(&["f1", "f2"]);
        let _f2 = aim.answer(&aimed("[1,0]"));
        assert!(refused(aim.answer(r#"{"other":true}"#)));
        let mut aim = start(&["f1", "f2"]);
        let _f2 = aim.answer(&aimed("[1,0]"));
        assert!(refused(aim.answer("")), "a frame that is gone");
        assert!(refused(start(&["f1"]).answer("")), "its own frame is gone");
        // No path; nonsense; an answer that says nothing.
        assert!(refused(start(&["f1"]).answer(&aimed("[]"))));
        for raw in ["", "null", "{}", "[1]"] {
            let mut aim = start(&["f1"]);
            let _page = aim.answer(&aimed("[0]"));
            assert!(refused(aim.answer(raw)), "{raw}");
        }
    }
}
