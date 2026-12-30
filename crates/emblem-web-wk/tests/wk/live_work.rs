//! What a page is in the middle of keeps its tab awake (#114), with real pages: the engine as the
//! app runs it, over the real web engine, with a clock and timers the test moves. Each signal both
//! ways: the tab is awake long after its time while the signal lasts, and sleeps once it ended. The
//! same cases as on Windows (`emblem-web-wv2/tests/win/live_work.rs`), and what only WebKit says.

use std::sync::Arc;

use emblem_blueprint::{Flags, Settings};
use emblem_domain::{BrowserState, InUse, Life, Tab};
use emblem_engine::cmds::{AgentAction, SnapshotMode};
use emblem_engine::{Call, Capabilities, Engine, Outcome, Registry, WebError, cmds};
use emblem_testkit::{FakeClock, FakeHost};
use objc2::rc::{Weak, autoreleasepool};
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol as _, Sel};
use objc2::{msg_send, sel};
use serde_json::{Value, json};

use super::*;

type Res<T> = Result<T, String>;

const HOUR: u64 = 3_600_000;
/// What is typed in the pages. It must never come out of them.
const TYPED: &str = "typed-sentinel-5521";
/// How long a page may take for something that is not a load.
const SOON: u64 = 12_000;

pub(super) const TESTS: &[&str] = &[
    "live_work_sound_holds_a_tab_until_it_ends",
    "live_work_a_camera_or_microphone_holds_a_tab_until_the_page_lets_go",
    "live_work_stop_ends_every_capture_of_a_page",
    "live_work_a_page_that_takes_the_camera_again_after_a_reload_is_held",
    "live_work_typed_text_holds_a_tab_until_it_is_gone",
    "live_work_text_is_found_in_every_kind_of_field_and_frame",
    "live_work_text_a_page_writes_back_as_the_default_is_found",
    "live_work_a_video_the_page_floats_holds_a_tab_until_it_is_back",
    "live_work_a_pin_with_sound_outlives_leaving_its_space",
    "live_work_a_page_that_does_not_answer_is_held",
    "live_work_a_muted_tab_plays_on_through_a_new_page_and_a_sleep",
];

/// The pages, by path. `None`: not one of these.
pub(super) fn page(path: &str, port: u16) -> Option<String> {
    let body = match path.split_once('?').map_or(path, |(p, _)| p) {
        "/live/plain" => "<p>nothing going on</p>".to_owned(),
        // Quiet (-50 dB), but not silence.
        "/live/sound" => "<script>\
             window.start = async () => { const c = window.c = new AudioContext(); \
             const o = c.createOscillator(), g = c.createGain(); g.gain.value = 0.003; \
             o.connect(g).connect(c.destination); o.start(); await c.resume(); };\
             window.stop = () => window.c.suspend();</script>"
            .to_owned(),
        "/live/capture" => "<script>\
             window.ask = (what) => { window.got = 'asked'; \
             navigator.mediaDevices.getUserMedia(what).then(\
             (s) => { window.stream = s; window.got = 'yes'; }, (e) => { window.got = e.name; }); };\
             window.askScreen = () => { window.got = 'asked'; \
             navigator.mediaDevices.getDisplayMedia({video:true}).then(\
             (s) => { window.stream = s; window.got = 'yes'; }, (e) => { window.got = e.name; }); };\
             if (location.search) { window.ask({video:true}); }</script>"
            .to_owned(),
        "/live/form" => "<input id='f' value='from the page'><textarea id='t'></textarea>\
             <input type='hidden' value='x'><input type='checkbox' checked>\
             <input type='range' value='7'><div id='ed' contenteditable></div>\
             <div id='host'></div>\
             <script>document.getElementById('host').attachShadow({mode:'open'}).innerHTML = \
             '<input id=\"s\">';\
             window.addEventListener('message', (e) => { document.getElementById('f').value = e.data; });\
             </script>"
            .to_owned(),
        "/live/framed" => format!(
            "<iframe id='same' src='/live/form'></iframe>\
             <iframe id='other' src='http://localhost:{port}/live/form'></iframe>"
        ),
        // Writes what is typed back as the field's default, as React does.
        "/live/react" => "<input id='f'><button id='b'>next</button><script>\
             const f = document.getElementById('f'); \
             f.addEventListener('input', () => { f.defaultValue = f.value; });</script>"
            .to_owned(),
        // A frame of another site, with one of this site inside it.
        "/live/nested" => format!("<iframe src='http://localhost:{port}/live/nested-in'></iframe>"),
        "/live/nested-in" => format!(
            "<iframe src='http://127.0.0.1:{port}/live/form'></iframe><script>\
             window.addEventListener('message', (e) => frames[0].postMessage(e.data, '*'));</script>"
        ),
        // One frame more than are looked at.
        "/live/many" => "<iframe srcdoc='<p>x'></iframe>".repeat(32),
        "/live/hang" => "<script>window.hang = () => { \
             setTimeout(() => { const end = Date.now() + 60000; while (Date.now() < end) {} }, 50); \
             };</script>"
            .to_owned(),
        _ => return None,
    };
    Some(format!(
        "<!doctype html><html><head><title>Live</title></head><body>{body}</body></html>"
    ))
}

/// The web engine, with what goes through it kept: the timers (the test fires them) and which views
/// were made.
struct Web<'a> {
    web: &'a mut WkEngine,
    timers: &'a mut Vec<ReplyId>,
}

impl WebEngine for Web<'_> {
    fn capabilities(&self) -> Capabilities {
        self.web.capabilities()
    }

    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
        if let Effect::Timer { reply, .. } = e {
            self.timers.push(*reply);
        }
        self.web.apply(e)
    }

    fn pip_active(&self, tab: TabId) -> Option<bool> {
        self.web.pip_active(tab)
    }
}

/// A browser over the live harness.
struct Browser {
    h: H,
    engine: Engine,
    host: FakeHost,
    clock: Arc<FakeClock>,
    timers: Vec<ReplyId>,
    /// Everything the web engine reported, as text.
    said: String,
    mtm: MainThreadMarker,
}

impl Browser {
    fn new(mtm: MainThreadMarker, port: u16, r: &mut Report) -> Res<Self> {
        let h = H::new(mtm, port, r).ok_or("no harness")?;
        let clock = Arc::new(FakeClock::new(1_000));
        let state = BrowserState {
            settings: Settings {
                flags: Flags {
                    spaces: true,
                    ..Flags::default()
                },
                ..Settings::default()
            },
            ..BrowserState::default()
        };
        let registry = Registry::build(cmds::all()).map_err(|e| e.to_string())?;
        Ok(Self {
            h,
            engine: Engine::new(registry, state, clock.clone()),
            host: FakeHost::new(),
            clock,
            timers: Vec::new(),
            said: String::new(),
            mtm,
        })
    }

    fn run(&mut self, id: &str, params: Value, call: Call) -> Res<Value> {
        let mut web = Web {
            web: &mut self.h.engine,
            timers: &mut self.timers,
        };
        let done = self
            .engine
            .execute(id, params, call, &mut web, &mut self.host)
            .map_err(|e| format!("{id}: {e}"))?;
        self.show();
        match done {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(_) => Ok(Value::Null),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Res<Value> {
        self.run(id, params, Call::ui())
    }

    /// Shows the page of the selected tab and hides the others, as the window does.
    fn show(&self) {
        let st = self.engine.snapshot();
        let strips = std::iter::once(&st.strip).chain(st.parked.values());
        for tab in strips.flat_map(|s| &s.tabs) {
            let Some(surface) = tab.surface else { continue };
            let shown = st.strip.selected == Some(tab.id);
            let Some(view) = self.h.engine.native_view(surface) else {
                continue;
            };
            // SAFETY: reads the view tree on the main thread.
            if shown && unsafe { view.superview() }.is_none() {
                if let Ok(web) = view.clone().downcast::<WKWebView>() {
                    test_devices(&web);
                }
                self.h.show(surface);
            }
            if view.isHidden() == shown {
                view.setHidden(!shown);
            }
        }
    }

    fn event(&mut self, event: WebEvent) {
        self.said.push_str(&format!("{event:?}\n"));
        let mut web = Web {
            web: &mut self.h.engine,
            timers: &mut self.timers,
        };
        if let Err(e) = self.engine.on_web_event(event, &mut web, &mut self.host) {
            println!("  (event refused: {e})");
        }
        self.show();
    }

    fn pump(&mut self) {
        self.h.step();
        for event in std::mem::take(&mut self.h.seen) {
            self.event(event);
        }
    }

    fn pump_for(&mut self, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            self.pump();
        }
    }

    fn until(&mut self, what: &str, mut ok: impl FnMut(&mut Self) -> bool) -> Res<()> {
        let end = Instant::now() + Duration::from_millis(SOON);
        while !ok(self) {
            if Instant::now() > end {
                return Err(format!("timed out: {what}"));
            }
            self.pump();
        }
        Ok(())
    }

    fn tab(&self, id: TabId) -> Res<&Tab> {
        let st = self.engine.snapshot();
        st.strip_holding(id)
            .and_then(|s| s.get(id))
            .ok_or_else(|| format!("{id:?} is gone"))
    }

    fn holds(&self, id: TabId, what: impl Fn(&Tab) -> bool) -> bool {
        self.tab(id).is_ok_and(what)
    }

    /// Opens `path` in a new tab, in front.
    fn open(&mut self, path: &str) -> Res<TabId> {
        self.said.clear();
        let url = self.h.url(path);
        self.ui("tab.new", json!({ "url": url.as_str() }))?;
        let id = self.engine.snapshot().strip.selected.ok_or("no tab")?;
        self.until("the page loads", |b| {
            b.said.contains(&format!("LoadFinished {{ tab: {id:?} }}"))
        })?;
        Ok(id)
    }

    fn select(&mut self, id: TabId) -> Res<()> {
        self.ui("tab.select", json!({ "id": id })).map(|_| ())
    }

    /// Runs `script` in the page's own world, as if the person had clicked (WebKit gives a script of
    /// the app that right).
    fn click(&mut self, id: TabId, script: &str) {
        if let Err(e) = self.eval(id, &format!("{script}; 1")) {
            println!("  ({e})");
        }
    }

    /// The answer of a script in the page's own world. Other events stay for the engine.
    fn eval(&mut self, id: TabId, script: &str) -> Res<String> {
        let web = self.h.web(id).ok_or("no view")?;
        let said = Rc::new(RefCell::new(None));
        let to = Rc::clone(&said);
        let done = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
            wk::guard(|| {
                // SAFETY: WebKit passes valid objects or nil, alive for the call.
                let (value, error) = unsafe { (value.as_ref(), error.as_ref()) };
                to.replace(Some(match (value, error) {
                    (_, Some(e)) => Err(e.localizedDescription().to_string()),
                    (Some(v), None) => Ok(v
                        .downcast_ref::<NSString>()
                        .map_or_else(String::new, NSString::to_string)),
                    (None, None) => Ok(String::new()),
                }));
            });
        });
        // SAFETY: a live view, the page's world and a block, on the main thread.
        unsafe {
            web.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                &NSString::from_str(script),
                None,
                &WKContentWorld::pageWorld(self.mtm),
                Some(&done),
            );
        }
        let end = Instant::now() + Duration::from_secs(5);
        while said.borrow().is_none() && Instant::now() < end {
            self.h.step();
        }
        said.take()
            .unwrap_or_else(|| Err("no answer in 5 s".to_owned()))
    }

    /// An agent's call on the page, and the page's answer.
    fn agent(&mut self, effect: impl FnOnce(ReplyId) -> Effect) -> Res<String> {
        self.h.next_reply += 1;
        let reply = ReplyId(self.h.next_reply);
        self.h.apply(effect(reply))?;
        match self.h.wait(
            8000,
            |e| matches!(e, WebEvent::EvalResult { reply: r, .. } if *r == reply),
        ) {
            Some(WebEvent::EvalResult { value, .. }) => value,
            _ => Err("no answer to the agent's call".to_owned()),
        }
    }

    /// The page of `id`, which left the screen, has said what it holds.
    fn answered(&mut self, id: TabId) -> Res<()> {
        self.until("the page answers", |b| {
            b.holds(id, |t| t.hold.asking.is_none())
        })
    }

    /// An hour later the sleeper runs. Is `id` awake still?
    fn awake_after_an_hour(&mut self, id: TabId) -> Res<bool> {
        let surface = self.tab(id)?.surface;
        self.clock.advance(HOUR);
        self.run("tabs.tick", json!({}), Call::internal())?;
        let awake = self.tab(id)?.life.has_view();
        let view = surface.and_then(|s| self.h.engine.native_view(s));
        if awake != view.is_some() {
            return Err(format!("{id:?}: the tab and its view disagree"));
        }
        if !awake && self.tab(id)?.life != Life::Sleeping {
            return Err(format!("{id:?} is {:?}", self.tab(id)?.life));
        }
        Ok(awake)
    }

    /// The sound of `id` stopped, and the gap after it is over.
    fn sound_over(&mut self, id: TabId) -> Res<()> {
        self.until("the sound's end is told", |b| {
            b.holds(id, |t| t.hold.quiet.is_some())
        })?;
        let reply = *self.timers.last().ok_or("no timer for the gap")?;
        self.event(WebEvent::TimerFired { reply });
        Ok(())
    }

    /// A real click or key on the element `el` of the page's snapshot.
    fn act(&mut self, id: TabId, el: &str, action: AgentAction, keys: Option<&str>) -> Res<()> {
        self.agent(|reply| Effect::AgentSnapshot {
            tab: id,
            mode: SnapshotMode::Interactive,
            ref_id: None,
            frame: None,
            max_chars: 20_000,
            reply,
            max_units: TEST_EVAL_UNITS,
        })?;
        self.agent(|reply| Effect::AgentAct {
            tab: id,
            ref_id: el.to_owned(),
            action,
            value: None,
            keys: keys.map(str::to_owned),
            checked: None,
            max_chars: 20_000,
            reply,
            max_units: TEST_EVAL_UNITS,
        })?;
        Ok(())
    }

    /// Answers every question for a device until the page heard back.
    fn devices(&mut self, id: TabId, answer: &str) -> Res<String> {
        self.until("the page hears back", |b| {
            let asked = b.tab(id).ok().and_then(|t| t.dialogs.first().map(|d| d.id));
            if let Some(dialog) = asked {
                let params = json!({ "id": dialog, "answer": answer });
                if let Err(e) = b.ui("dialog.answer", params) {
                    println!("  ({e})");
                }
            }
            b.eval(id, "window.got").is_ok_and(|got| got != "asked")
        })?;
        self.eval(id, "window.got")
    }
}

/// Runs one of `TESTS`. `false`: not one of them.
pub(super) fn run(name: &str, mtm: MainThreadMarker, port: u16, r: &mut Report) -> bool {
    let test = match name {
        "live_work_sound_holds_a_tab_until_it_ends" => sound,
        "live_work_a_camera_or_microphone_holds_a_tab_until_the_page_lets_go" => capture,
        "live_work_stop_ends_every_capture_of_a_page" => stopped,
        "live_work_a_page_that_takes_the_camera_again_after_a_reload_is_held" => captured_again,
        "live_work_typed_text_holds_a_tab_until_it_is_gone" => typed,
        "live_work_text_is_found_in_every_kind_of_field_and_frame" => fields,
        "live_work_text_a_page_writes_back_as_the_default_is_found" => written_back,
        "live_work_a_video_the_page_floats_holds_a_tab_until_it_is_back" => floated,
        "live_work_a_pin_with_sound_outlives_leaving_its_space" => pinned,
        "live_work_a_page_that_does_not_answer_is_held" => hangs,
        "live_work_a_muted_tab_plays_on_through_a_new_page_and_a_sleep" => muted,
        _ => return false,
    };
    match Browser::new(mtm, port, r) {
        Ok(mut b) => {
            if let Err(e) = test(&mut b, r) {
                check(r, false, &e);
            }
            check(
                r,
                !b.said.contains(TYPED),
                "no event carries what was typed",
            );
        }
        Err(e) => check(r, false, &e),
    }
    true
}

fn check(r: &mut Report, ok: bool, what: &str) {
    r.check(what, ok, "");
}

/// WebKit's own test picture and tone instead of this Mac's camera and microphone (so macOS asks
/// nothing), for a page of this machine, which counts as on screen although this window is never in
/// front.
fn test_devices(web: &WKWebView) {
    // SAFETY: a live view on the main thread.
    let prefs = unsafe { web.configuration().preferences() };
    let set = |to: &AnyObject, sel: Sel, on: bool| {
        // SAFETY: asks any object whether it answers `sel`.
        let answers: bool = unsafe { msg_send![to, respondsToSelector: sel] };
        if answers {
            // SAFETY: the object answers the setter (just asked); it takes one `BOOL`.
            unsafe {
                objc2::runtime::MessageReceiver::send_message::<_, ()>(to, sel, (Bool::new(on),))
            };
        }
    };
    set(&prefs, sel!(_setMockCaptureDevicesEnabled:), true);
    set(&prefs, sel!(_setMediaDevicesEnabled:), true);
    set(
        &prefs,
        sel!(_setMediaCaptureRequiresSecureConnection:),
        false,
    );
    set(web, sel!(_setWindowOcclusionDetectionEnabled:), false);
}

fn sound(b: &mut Browser, r: &mut Report) -> Res<()> {
    let a = b.open("/live/sound")?;
    b.click(a, "window.start()");
    b.until("the sound is told", |b| b.holds(a, |t| t.hold.audio))?;
    b.open("/live/plain")?;
    b.answered(a)?;
    check(r, b.awake_after_an_hour(a)?, "awake while it plays");
    b.eval(a, "window.stop(); 1")?;
    b.until("the sound's end is told", |b| {
        b.holds(a, |t| t.hold.quiet.is_some())
    })?;
    check(r, b.awake_after_an_hour(a)?, "awake in the gap after it");
    b.sound_over(a)?;
    check(r, !b.awake_after_an_hour(a)?, "asleep after it");
    Ok(())
}

fn typed(b: &mut Browser, r: &mut Report) -> Res<()> {
    let a = b.open("/live/form")?;
    let behind = b.open("/live/plain")?;
    b.answered(a)?;
    check(
        r,
        !b.tab(a)?.hold.any(),
        "a form nobody touched holds nothing",
    );
    b.select(a)?;
    b.eval(
        a,
        &format!("document.getElementById('f').value = '{TYPED}'; 1"),
    )?;
    b.select(behind)?;
    check(r, b.tab(a)?.hold.asking.is_some(), "held until it answered");
    b.answered(a)?;
    check(r, b.tab(a)?.hold.form_dirty, "the page said yes");
    check(r, b.awake_after_an_hour(a)?, "awake with text");
    let still = b.eval(a, "document.getElementById('f').value")?;
    check(r, still == TYPED, "the text is still there");
    b.select(a)?;
    b.eval(
        a,
        "const f = document.getElementById('f'); f.value = f.defaultValue; 1",
    )?;
    b.select(behind)?;
    b.answered(a)?;
    check(
        r,
        !b.awake_after_an_hour(a)?,
        "asleep once the text is gone",
    );
    Ok(())
}

fn fields(b: &mut Browser, r: &mut Report) -> Res<()> {
    let insert = format!("document.execCommand('insertText', false, '{TYPED}')");
    let by_id = |id: &str| format!("document.getElementById('{id}')");
    let same = "document.getElementById('same').contentDocument.getElementById";
    let into = |id: &str| format!("{}.focus(); {insert}", by_id(id));
    let set = |field: String| format!("{field}.value = '{TYPED}'");
    let post = |to: String| format!("{to}.postMessage('{TYPED}', '*')");
    let shadow = format!("{}.shadowRoot.getElementById('s')", by_id("host"));
    let apart = format!("{}.contentWindow", by_id("other"));
    let cases: Vec<(&str, &str, String, bool)> = vec![
        ("untouched", "/live/form", String::new(), false),
        ("textarea", "/live/form", set(by_id("t")), true),
        ("with the caret still in it", "/live/form", into("t"), true),
        ("rich editor", "/live/form", into("ed"), true),
        ("shadow root", "/live/form", set(shadow), true),
        ("frames, untouched", "/live/framed", String::new(), false),
        (
            "frame of the same site",
            "/live/framed",
            set(format!("{same}('f')")),
            true,
        ),
        (
            "frame of another site",
            "/live/framed",
            post(apart.clone()),
            true,
        ),
        (
            "nested frames, untouched",
            "/live/nested",
            String::new(),
            false,
        ),
        (
            "nested frame",
            "/live/nested",
            post("frames[0]".to_owned()),
            true,
        ),
        (
            "more frames than are looked at",
            "/live/many",
            String::new(),
            true,
        ),
    ];
    // This one keeps text in a frame of another site all the while: it is nobody else's.
    let other = b.open("/live/framed")?;
    b.pump_for(500);
    b.click(
        other,
        &format!(
            "{}.contentWindow.postMessage('{TYPED}', '*')",
            by_id("other")
        ),
    );
    b.pump_for(300);
    for (name, path, script, held) in cases {
        let a = b.open(path)?;
        b.pump_for(300);
        if !script.is_empty() {
            b.click(a, &format!("{{ {script} }}"));
            b.pump_for(300);
        }
        let started = Instant::now();
        b.open("/live/plain")?;
        b.answered(a)?;
        let found = b.tab(a)?.hold.form_dirty;
        println!(
            "  {name}: text {found}, {} ms",
            started.elapsed().as_millis()
        );
        check(r, found == held, &format!("{name}: text {found}"));
        check(r, !b.said.contains(TYPED), "the answer carries no text");
        check(
            r,
            b.awake_after_an_hour(a)? == held,
            &format!("{name}: sleep"),
        );
    }
    check(r, b.tab(other)?.hold.form_dirty, "the other tab's own text");
    Ok(())
}

/// A field whose value is always its default: only the browser knows that a person changed it.
/// Needs real keys and a real click, not a script.
fn written_back(b: &mut Browser, r: &mut Report) -> Res<()> {
    let a = b.open("/live/react")?;
    b.act(a, "e1", AgentAction::Click, None)?;
    b.act(a, "e1", AgentAction::Press, Some("a"))?;
    b.act(a, "e2", AgentAction::Click, None)?;
    b.pump_for(300);
    b.open("/live/plain")?;
    b.answered(a)?;
    check(r, b.tab(a)?.hold.form_dirty, "text is found");
    check(r, b.awake_after_an_hour(a)?, "awake with it");
    let a = b.open("/live/react")?;
    b.open("/live/plain")?;
    b.answered(a)?;
    check(r, !b.awake_after_an_hour(a)?, "asleep without");
    Ok(())
}

fn pinned(b: &mut Browser, r: &mut Report) -> Res<()> {
    let quiet = b.open("/live/plain")?;
    b.ui("tab.pin", json!({ "id": quiet, "pinned": true }))?;
    let a = b.open("/live/sound")?;
    b.ui("tab.pin", json!({ "id": a, "pinned": true }))?;
    b.click(a, "window.start()");
    b.until("the sound is told", |b| b.holds(a, |t| t.hold.audio))?;
    b.answered(quiet)?;
    b.ui("space.new", json!({ "name": "Elsewhere" }))?;
    b.answered(a)?;
    check(
        r,
        b.tab(quiet)?.life == Life::Sleeping,
        "a quiet pin sleeps",
    );
    check(r, b.tab(a)?.life.has_view(), "the one that plays does not");
    check(r, b.awake_after_an_hour(a)?, "nor later, while it plays");
    b.eval(a, "window.stop(); 1")?;
    b.sound_over(a)?;
    check(r, b.tab(a)?.life == Life::Sleeping, "asleep when it ended");
    Ok(())
}

fn hangs(b: &mut Browser, r: &mut Report) -> Res<()> {
    let view = autoreleasepool(|_| {
        let a = b.open("/live/hang")?;
        b.click(a, "window.hang()");
        b.pump_for(500);
        b.open("/live/plain")?;
        b.pump_for(3_000);
        check(r, b.tab(a)?.hold.asking.is_some(), "no answer yet");
        check(r, b.awake_after_an_hour(a)?, "a page that hangs is held");
        let view = b.h.web(a).map(|web| Weak::new(&*web)).ok_or("no view")?;
        b.ui("tab.close", json!({ "id": a }))?;
        Res::Ok(view)
    })?;
    // The question it never answers does not keep its view.
    b.until("the view goes", |b| {
        autoreleasepool(|_| b.pump());
        view.load().is_none()
    })?;
    Ok(())
}

fn capture(b: &mut Browser, r: &mut Report) -> Res<()> {
    // Refused: nothing is captured. (First: Emblem keeps a yes for the site.)
    let a = b.open("/live/capture")?;
    b.click(a, "window.ask({audio:true})");
    let got = b.devices(a, "cancel")?;
    check(r, got == "NotAllowedError", &format!("refused: {got}"));
    b.open("/live/plain")?;
    b.answered(a)?;
    check(r, !b.awake_after_an_hour(a)?, "a refusal holds nothing");
    for (what, microphone, camera) in [
        ("{audio:true}", true, false),
        ("{video:true}", false, true),
        ("{audio:true,video:true}", true, true),
    ] {
        let a = b.open("/live/capture")?;
        b.click(a, &format!("window.ask({what})"));
        let got = b.devices(a, "accept")?;
        check(r, got == "yes", &format!("{what}: the page got it: {got}"));
        let devices = InUse {
            camera,
            microphone,
            screen: false,
        };
        b.until("each device is told", |b| {
            b.holds(a, |t| t.hold.in_use == devices)
        })?;
        b.open("/live/plain")?;
        b.answered(a)?;
        check(r, b.awake_after_an_hour(a)?, &format!("{what}: awake"));
        // WebKit says when a capture ends, so the page need not go for its tab to sleep.
        b.eval(a, "window.stream.getTracks().forEach((t) => t.stop()); 1")?;
        b.until("its end is told", |b| b.holds(a, |t| !t.hold.capture))?;
        check(
            r,
            !b.awake_after_an_hour(a)?,
            &format!("{what}: asleep once the page let go"),
        );
    }
    Ok(())
}

/// **Stop** (`tab.stopCapture`, #80) ends the camera, the microphone and the screen: the page sees
/// its tracks end, and may ask again.
fn stopped(b: &mut Browser, r: &mut Report) -> Res<()> {
    let tracks = "window.stream.getTracks().map((t) => t.readyState).join()";
    for (ask, live, over) in [
        (
            "window.ask({audio:true,video:true})",
            "live,live",
            "ended,ended",
        ),
        ("window.askScreen()", "live", "ended"),
        ("window.ask({video:true})", "live", "ended"),
    ] {
        let a = b.open("/live/capture")?;
        b.click(a, ask);
        let got = b.devices(a, "accept")?;
        check(r, got == "yes", &format!("{ask}: the page got it: {got}"));
        b.until("the capture is told", |b| {
            b.holds(a, |t| t.hold.in_use.any())
        })?;
        let screen = b.tab(a)?.hold.in_use.screen;
        check(r, screen == ask.contains("Screen"), "a screen or a device");
        check(r, b.eval(a, tracks)? == live, "it runs");
        b.open("/live/plain")?;
        b.ui("tab.stopCapture", json!({ "id": a }))?;
        b.until("its end is told", |b| b.holds(a, |t| !t.hold.in_use.any()))?;
        let now = b.eval(a, tracks)?;
        check(r, now == over, &format!("the page's tracks: {now}"));
    }
    Ok(())
}

/// WebKit says up to 3 s late that a capture ended, and nothing at all when the next page takes the
/// camera before that. The engine forgets the old page's capture when the new one commits.
fn captured_again(b: &mut Browser, r: &mut Report) -> Res<()> {
    let a = b.open("/live/capture")?;
    b.click(a, "window.ask({video:true})");
    let got = b.devices(a, "accept")?;
    check(r, got == "yes", &format!("the page got it: {got}"));
    b.until("the capture is told", |b| b.holds(a, |t| t.hold.capture))?;
    b.click(a, "location.href = '/live/capture?again'");
    b.until("the next page has it too", |b| {
        b.eval(a, "location.search + window.got")
            .is_ok_and(|got| got == "?againyes")
    })?;
    b.pump_for(4_000);
    check(
        r,
        b.tab(a)?.hold.capture,
        "held for the next page's capture",
    );
    b.open("/live/plain")?;
    b.answered(a)?;
    check(r, b.awake_after_an_hour(a)?, "awake");
    b.click(a, "location.href = '/live/plain'");
    b.until("a page without one", |b| b.holds(a, |t| !t.hold.capture))?;
    b.pump_for(500);
    check(
        r,
        !b.awake_after_an_hour(a)?,
        "asleep after a page without one",
    );
    Ok(())
}

fn floated(b: &mut Browser, r: &mut Report) -> Res<()> {
    let a = b.open("/pip?v=a:320x180:p")?;
    b.until("the video plays", |b| {
        b.eval(a, "String(document.body.getAttribute('data-ready'))")
            .is_ok_and(|v| v == "1")
    })?;
    let floats = "String(!!document.pictureInPictureElement)";
    b.click(a, "document.getElementById('a').requestPictureInPicture()");
    b.until("the video floats", |b| {
        b.eval(a, floats).is_ok_and(|v| v == "true")
    })?;
    b.open("/live/plain")?;
    b.answered(a)?;
    check(r, b.tab(a)?.pip, "the tab floats a video");
    for _ in 0..2 {
        check(r, b.awake_after_an_hour(a)?, "awake while it floats");
        b.pump_for(500);
    }
    b.click(a, "document.exitPictureInPicture()");
    b.until("the video is back", |b| {
        b.eval(a, floats).is_ok_and(|v| v == "false")
    })?;
    b.pump_for(1_000);
    // The sleeper asks WebKit itself, so it knows at once.
    check(r, !b.awake_after_an_hour(a)?, "asleep once it is back");
    Ok(())
}

/// What WebKit says is muted in the view of `id` (`_WKMediaMutedState`).
fn muted_bits(b: &Browser, id: TabId) -> Res<usize> {
    let web = b.h.web(id).ok_or("no view")?;
    if !web.respondsToSelector(sel!(_mediaMutedState)) {
        return Err("this WebKit does not say what is muted".to_owned());
    }
    // SAFETY: the view answers the selector (just asked): no argument, an `NSUInteger`.
    Ok(unsafe { msg_send![&*web, _mediaMutedState] })
}

/// Mute Tab (#6). WebKit says what it silenced; that nothing is heard is for ears.
fn muted(b: &mut Browser, r: &mut Report) -> Res<()> {
    let id = b.open("/live/sound")?;
    let was = muted_bits(b, id)?;
    b.click(id, "window.start()");
    b.until("the sound is told", |b| b.holds(id, Tab::plays_sound))?;
    b.ui("tab.mute", json!({ "id": id }))?;
    b.pump_for(1_500);
    check(
        r,
        was == 0 && muted_bits(b, id)? == 1,
        "muted: its sound, and nothing else",
    );
    let state = b.eval(id, "window.c.state")?;
    let on = b.holds(id, Tab::plays_sound);
    check(
        r,
        state == "running" && on,
        &format!("it plays on ({state}, still told as playing: {on})"),
    );

    // The camera's bit, set by someone else, is left as it is.
    let web = b.h.web(id).ok_or("no view")?;
    // SAFETY: the view answers the selector (`Capabilities::mute`): one `NSUInteger`, no answer.
    let () = unsafe { msg_send![&*web, _setPageMuted: 3usize] };
    b.ui("tab.mute", json!({ "id": id }))?;
    check(
        r,
        muted_bits(b, id)? == 2,
        "heard again: only the sound's bit changes",
    );
    b.ui("tab.mute", json!({ "id": id }))?;

    // Another page, of another site, in the same tab.
    b.said.clear();
    let other = format!("http://localhost:{}/live/sound", b.h.port);
    b.ui("tab.navigate", json!({ "id": id, "url": other }))?;
    b.until("the other page loads", |b| {
        b.said.contains(&format!("LoadFinished {{ tab: {id:?} }}"))
    })?;
    check(
        r,
        muted_bits(b, id)? & 1 == 1,
        "still muted on another site's page",
    );

    // Asleep and awake again: a new view, muted before its page plays.
    b.sound_over(id)?;
    b.open("/live/plain")?;
    b.answered(id)?;
    check(
        r,
        !b.awake_after_an_hour(id)?,
        "it sleeps when nothing plays",
    );
    b.said.clear();
    b.select(id)?;
    check(
        r,
        muted_bits(b, id)? & 1 == 1,
        "its new view is muted at once",
    );
    b.until("it loads again", |b| {
        b.said.contains(&format!("LoadFinished {{ tab: {id:?} }}"))
    })?;
    check(r, muted_bits(b, id)? & 1 == 1, "and after its page loaded");
    Ok(())
}
