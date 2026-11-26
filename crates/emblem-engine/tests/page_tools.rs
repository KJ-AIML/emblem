//! The page tools of P3e (`page.print`, `page.exportPdf`, `page.savePage`, `page.share`,
//! `page.inspect`, `tab.stop`, `tab.stopSound`) through `Engine::execute` and
//! `Engine::on_web_event`, with the real registry and the fakes of `emblem-testkit`.

use std::error::Error;
use std::sync::Arc;

use emblem_domain::{BrowserState, Life};
use emblem_engine::{
    Call, Effect, Engine, EngineError, InspectPanel, Outcome, Registry, SaveKind, WebError,
    WebEvent, cmds,
};
use emblem_primitives::{ErrorCode, ReplyId, SiteUrl, TabId};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const PAGE: &str = "https://harbor.example/2026/lighthouse";

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
}

impl W {
    fn new() -> Res<W> {
        W::with_state(BrowserState::default())
    }

    /// The flag `web_inspector` on, and a web engine with an inspector (`inspector` false: none).
    fn inspecting(inspector: bool) -> Res<W> {
        let mut state = BrowserState {
            has_inspector: inspector,
            ..BrowserState::default()
        };
        state.settings.flags.web_inspector = true;
        W::with_state(state)
    }

    fn with_state(state: BrowserState) -> Res<W> {
        let clock = Arc::new(FakeClock::new(0));
        Ok(W {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock),
            web: FakeWeb::new(),
            host: FakeHost::new(),
        })
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Outcome<Value>, EngineError> {
        self.engine
            .execute(id, params, call, &mut self.web, &mut self.host)
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        match self.exec(id, params, Call::ui())? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn pending(&mut self, id: &str, params: Value) -> Result<ReplyId, EngineError> {
        match self.exec(id, params, Call::ui())? {
            Outcome::Pending(r) => Ok(r),
            Outcome::Ready(v) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("expected Pending, got Ready({v})"),
            )),
        }
    }

    fn web_event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        self.engine.on_web_event(e, &mut self.web, &mut self.host)
    }

    fn open(&mut self, params: Value) -> Res<TabId> {
        let out = self.ui("tab.new", params)?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    /// A loaded web page, selected.
    fn page(&mut self) -> Res<TabId> {
        let tab = self.open(json!({ "url": PAGE }))?;
        self.web_event(WebEvent::LoadFinished { tab })?;
        self.web_event(WebEvent::Title {
            tab,
            title: "The Quiet Lighthouse".to_owned(),
        })?;
        Ok(tab)
    }

    fn loading(&self, tab: TabId) -> Res<bool> {
        Ok(self
            .engine
            .snapshot()
            .strip
            .get(tab)
            .ok_or("no tab")?
            .loading)
    }

    /// The answers the host got for `reply`.
    fn answers(&self, reply: ReplyId) -> Vec<&Result<Value, EngineError>> {
        self.host
            .replies
            .iter()
            .filter(|(r, _)| *r == reply)
            .map(|(_, v)| v)
            .collect()
    }

    /// The effects since `from` that are not the engine's own bookkeeping (timers, zoom).
    fn tools_since(&self, from: usize) -> Vec<&Effect> {
        self.web.applied[from..]
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Effect::Print { .. }
                        | Effect::ChooseSavePath { .. }
                        | Effect::SavePage { .. }
                        | Effect::Share { .. }
                        | Effect::Inspect { .. }
                        | Effect::StopLoading { .. }
                        | Effect::PauseMedia { .. }
                )
            })
            .collect()
    }

    /// A reader tab for a loaded article page; its id.
    fn reader(&mut self) -> Res<TabId> {
        let source = self.page()?;
        let reply = self.pending("reader.toggle", json!({ "id": source.0 }))?;
        let body: String = (1..=4)
            .map(|n| {
                format!(
                    "<p>Paragraph number {n} of the article is a sentence of a decent length, \
                     written so that the extractor counts it as prose.</p>"
                )
            })
            .collect();
        let html = format!(
            "<html><head><title>Lighthouse</title></head><body><article><h1>Lighthouse</h1>\
             {body}</article></body></html>"
        );
        self.web_event(WebEvent::EvalResult {
            reply,
            value: Ok(format!("{PAGE}\n{html}")),
        })?;
        let answers = self.answers(reply);
        let [Ok(v)] = answers.as_slice() else {
            return Err(format!("the toggle answered {answers:?}").into());
        };
        let reader: TabId = serde_json::from_value(v["id"].clone())?;
        self.web_event(WebEvent::LoadFinished { tab: reader })?;
        Ok(reader)
    }
}

fn code<T: std::fmt::Debug>(r: Result<T, EngineError>) -> Res<ErrorCode> {
    match r {
        Ok(v) => Err(format!("expected an error, got {v:?}").into()),
        Err(e) => Ok(e.code),
    }
}

fn message<T: std::fmt::Debug>(r: Result<T, EngineError>) -> Res<String> {
    match r {
        Ok(v) => Err(format!("expected an error, got {v:?}").into()),
        Err(e) => Ok(e.message),
    }
}

/// Every page tool that needs a web page, with the params that would act on `tab`.
fn page_tools(tab: TabId) -> Vec<(&'static str, Value)> {
    vec![
        ("page.print", json!({ "id": tab.0 })),
        ("page.exportPdf", json!({ "id": tab.0 })),
        ("page.savePage", json!({ "id": tab.0 })),
        (
            "page.exportPdf",
            json!({ "id": tab.0, "path": "/tmp/a.pdf" }),
        ),
        (
            "page.savePage",
            json!({ "id": tab.0, "path": "/tmp/a.webarchive" }),
        ),
        ("page.share", json!({ "id": tab.0 })),
        ("page.inspect", json!({ "id": tab.0, "panel": "inspector" })),
        ("tab.stopSound", json!({ "id": tab.0 })),
    ]
}

// ---- what a page tool acts on -----------------------------------------------------------------

#[test]
fn every_page_tool_refuses_a_blank_tab_an_internal_page_and_a_reader() -> Res<()> {
    let mut w = W::inspecting(true)?;
    let blank = w.open(json!({}))?;
    let from = w.web.applied.len();
    for (id, params) in page_tools(blank) {
        let got = w.exec(id, params, Call::ui());
        let words = message(got)?;
        assert!(words.ends_with("this tab has no page yet"), "{id}: {words}");
    }
    let internal = w.open(json!({ "url": "emblem://history" }))?;
    for (id, params) in page_tools(internal) {
        let got = w.exec(id, params, Call::ui());
        let words = message(got)?;
        assert!(words.ends_with("this is not a web page"), "{id}: {words}");
    }
    let reader = w.reader()?;
    assert_eq!(
        w.engine.snapshot().strip.get(reader).map(|t| t.life),
        Some(Life::Active)
    );
    for (id, params) in page_tools(reader) {
        let got = w.exec(id, params.clone(), Call::ui());
        assert_eq!(code(got)?, ErrorCode::Unavailable, "{id} {params}");
    }
    assert!(w.tools_since(from).is_empty(), "{:?}", w.tools_since(from));
    // tab.stop is not refused: nothing loads there, so it does nothing.
    for tab in [blank, internal, reader] {
        w.ui("tab.stop", json!({ "id": tab.0 }))?;
    }
    assert!(w.web.stopped.is_empty());
    Ok(())
}

#[test]
fn a_private_tab_may_print_save_and_share_but_not_be_inspected() -> Res<()> {
    let mut w = W::inspecting(true)?;
    let p = w.open(json!({ "url": PAGE, "private": true }))?;
    w.web_event(WebEvent::LoadFinished { tab: p })?;
    w.ui("page.print", json!({}))?;
    assert_eq!(w.web.printed, [p]);
    w.ui("page.exportPdf", json!({}))?;
    w.pending("page.savePage", json!({ "path": "/tmp/p.webarchive" }))?;
    assert_eq!(
        w.web.saved,
        [(p, SaveKind::WebArchive, "/tmp/p.webarchive".to_owned())]
    );
    w.ui("page.share", json!({}))?;
    let got = w.exec("page.inspect", json!({ "panel": "console" }), Call::ui());
    assert_eq!(code(got)?, ErrorCode::Unavailable);
    assert!(w.web.inspected.is_empty());
    Ok(())
}

#[test]
fn a_tab_without_its_view_is_not_printed() -> Res<()> {
    let mut w = W::new()?;
    // A restored session: the selected tab gets its view, the other stays a record with none.
    let doc = json!({ "version": 1, "tabs": [
        { "url": PAGE, "title": "", "pinned": false },
        { "url": "https://c.example/", "title": "", "pinned": false },
    ], "selected": 0 });
    w.exec("session.restore", json!({ "doc": doc }), Call::internal())?;
    let tabs: Vec<(TabId, bool)> = w
        .engine
        .snapshot()
        .strip
        .tabs
        .iter()
        .map(|t| (t.id, t.life.has_view()))
        .collect();
    let [(a, true), (c, false)] = tabs.as_slice() else {
        return Err(format!("want a view and a record, got {tabs:?}").into());
    };
    let got = w.exec("page.print", json!({ "id": c.0 }), Call::ui());
    assert_eq!(code(got)?, ErrorCode::Unavailable);
    let got = w.exec("tab.stopSound", json!({ "id": c.0 }), Call::ui());
    assert_eq!(code(got)?, ErrorCode::Unavailable);
    // Its address is known, so it can be shared.
    w.ui("page.share", json!({ "id": c.0 }))?;
    w.ui("page.print", json!({}))?;
    assert_eq!(w.web.printed, [*a]);
    Ok(())
}

#[test]
fn page_tools_are_for_the_window_and_tab_stop_for_scripts_too() -> Res<()> {
    let mut w = W::inspecting(true)?;
    let a = w.page()?;
    for (id, params) in page_tools(a) {
        let got = w.exec(id, params, Call::script());
        assert_eq!(code(got)?, ErrorCode::SurfaceDenied, "{id}");
    }
    assert!(w.web.saved.is_empty() && w.web.printed.is_empty());
    w.exec("tab.stop", json!({ "id": a.0 }), Call::script())?;
    Ok(())
}

// ---- page.print, page.share, page.inspect, tab.stopSound -------------------------------------

#[test]
fn print_share_and_stop_sound_send_their_effect() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://ann:secret@harbor.example/a?b=1#c" }))?;
    w.ui("page.print", json!({}))?;
    assert_eq!(w.web.printed, [a]);
    w.ui("page.share", json!({ "id": a.0 }))?;
    let shared: Vec<&SiteUrl> = w
        .web
        .applied
        .iter()
        .filter_map(|e| match e {
            Effect::Share { url } => Some(url),
            _ => None,
        })
        .collect();
    assert_eq!(
        shared.iter().map(|u| u.as_str()).collect::<Vec<_>>(),
        ["https://harbor.example/a?b=1#c"],
        "the address without its user name and password"
    );
    w.ui("tab.stopSound", json!({}))?;
    assert_eq!(w.web.paused, [a]);
    let got = w.exec("page.print", json!({ "id": 99 }), Call::ui());
    assert_eq!(code(got)?, ErrorCode::NotFound);
    Ok(())
}

#[test]
fn inspect_needs_the_flag_and_the_inspector() -> Res<()> {
    // The flag off (as by default), with an inspector.
    let mut state = BrowserState {
        has_inspector: true,
        ..BrowserState::default()
    };
    state.settings.flags.web_inspector = false;
    let mut w = W::with_state(state)?;
    w.page()?;
    let got = w.exec("page.inspect", json!({ "panel": "inspector" }), Call::ui());
    assert_eq!(code(got)?, ErrorCode::Unavailable);
    // The flag on, no inspector in the web engine.
    let mut w = W::inspecting(false)?;
    w.page()?;
    let got = w.exec("page.inspect", json!({ "panel": "inspector" }), Call::ui());
    assert_eq!(code(got)?, ErrorCode::Unavailable);
    assert!(w.web.inspected.is_empty());
    // Both: each panel.
    let mut w = W::inspecting(true)?;
    let a = w.page()?;
    for panel in ["inspector", "console", "element"] {
        w.ui("page.inspect", json!({ "panel": panel }))?;
    }
    assert_eq!(
        w.web.inspected,
        [
            (a, InspectPanel::Inspector),
            (a, InspectPanel::Console),
            (a, InspectPanel::Element)
        ]
    );
    let got = w.exec("page.inspect", json!({ "panel": "network" }), Call::ui());
    assert_eq!(code(got)?, ErrorCode::BadParams);
    Ok(())
}

/// P3e F1 (PT-4): the flag going off tells the web engine once (`InspectorOff`), so no view keeps
/// its inspector or the developer extras behind "Inspect Element"; on, or off again, says nothing.
#[test]
fn the_inspector_flag_going_off_turns_the_inspectors_off() -> Res<()> {
    let off_count = |w: &W| {
        w.web
            .applied
            .iter()
            .filter(|e| matches!(e, Effect::InspectorOff))
            .count()
    };
    let mut w = W::inspecting(true)?;
    w.page()?;
    w.ui("page.inspect", json!({ "panel": "inspector" }))?;
    assert_eq!(off_count(&w), 0);
    let flag = |on: bool| json!({ "key": "flags.web_inspector", "value": on });
    w.ui("settings.set", flag(false))?;
    assert_eq!(off_count(&w), 1);
    w.ui("settings.set", flag(false))?;
    w.page()?;
    assert_eq!(off_count(&w), 1, "off already: nothing more");
    w.ui("settings.set", flag(true))?;
    assert_eq!(off_count(&w), 1, "on: nothing");
    w.ui("settings.set", flag(false))?;
    assert_eq!(off_count(&w), 2);
    Ok(())
}

// ---- page.exportPdf, page.savePage ------------------------------------------------------------

#[test]
fn without_a_path_a_save_asks_where_with_the_suggested_name() -> Res<()> {
    let mut w = W::new()?;
    let a = w.page()?;
    let from = w.web.applied.len();
    assert_eq!(w.ui("page.exportPdf", json!({}))?, Value::Null);
    w.ui("page.savePage", json!({ "id": a.0 }))?;
    assert_eq!(
        w.tools_since(from),
        [
            &Effect::ChooseSavePath {
                tab: a,
                kind: SaveKind::Pdf,
                name: "The Quiet Lighthouse.pdf".to_owned(),
            },
            &Effect::ChooseSavePath {
                tab: a,
                kind: SaveKind::WebArchive,
                name: "The Quiet Lighthouse.webarchive".to_owned(),
            },
        ]
    );
    assert!(
        w.web.saved.is_empty(),
        "nothing is written before the person chooses"
    );
    // A page with no title offers its host.
    let b = w.open(json!({ "url": "https://untitled.example/x" }))?;
    let from = w.web.applied.len();
    w.ui("page.exportPdf", json!({ "id": b.0 }))?;
    assert_eq!(
        w.tools_since(from),
        [&Effect::ChooseSavePath {
            tab: b,
            kind: SaveKind::Pdf,
            name: "untitled.example.pdf".to_owned(),
        }]
    );
    Ok(())
}

#[test]
fn a_bad_path_is_refused_and_nothing_is_written() -> Res<()> {
    let mut w = W::new()?;
    w.page()?;
    let long = format!("/{}.pdf", "x".repeat(1_020));
    assert_eq!(long.len(), 1_025);
    for (id, path) in [
        ("page.exportPdf", "relative/a.pdf".to_owned()),
        ("page.exportPdf", "/tmp/a\0b.pdf".to_owned()),
        ("page.exportPdf", long),
        ("page.exportPdf", "/tmp/a.webarchive".to_owned()),
        ("page.savePage", "/tmp/a.pdf".to_owned()),
        ("page.savePage", "/tmp/".to_owned()),
    ] {
        let got = w.exec(id, json!({ "path": path }), Call::ui());
        assert_eq!(code(got)?, ErrorCode::BadParams, "{id} {path:?}");
    }
    assert!(w.web.saved.is_empty());
    Ok(())
}

/// P7 W0-S (audit b4): drive-rooted (`C:\...`) and UNC / extended-length (`\\server\share\...`,
/// `\\?\C:\...`) paths are accepted on every OS; drive-relative, single-backslash, bare-UNC and
/// missing-filename paths are refused with the same messages as Unix paths.
#[test]
fn windows_drive_and_unc_save_paths_are_checked_on_every_os() -> Res<()> {
    let mut w = W::new()?;
    let a = w.page()?;
    for (id, kind, path) in [
        ("page.exportPdf", SaveKind::Pdf, r"C:\Users\me\a.pdf"),
        ("page.exportPdf", SaveKind::Pdf, r"d:\out\Page.PDF"),
        ("page.exportPdf", SaveKind::Pdf, r"\\server\share\a.pdf"),
        ("page.exportPdf", SaveKind::Pdf, r"\\?\C:\a.pdf"),
        (
            "page.savePage",
            SaveKind::WebArchive,
            r"\\server\share\Page.webarchive",
        ),
    ] {
        let before = w.web.saved.len();
        let reply = w.pending(id, json!({ "path": path }))?;
        assert_eq!(
            w.web.saved[before..],
            [(a, kind, path.to_owned())],
            "{path}"
        );
        w.web_event(WebEvent::PageSaved {
            reply,
            value: Ok(42),
        })?;
    }

    let before = w.web.saved.len();
    for (path, want_msg) in [
        ("C:a.pdf", "path must be absolute"),
        ("a.pdf", "path must be absolute"),
        (r"\a.pdf", "path must be absolute"),
        (r"\\a.pdf", "path must be absolute"),
        (r"\\server\a.pdf", "path must be absolute"),
        (r"\\", "path must be absolute"),
        (r"1:\a.pdf", "path must be absolute"),
        (r"C:\", "path must name a file ending in .pdf"),
        (r"C:\x\.pdf", "path must name a file ending in .pdf"),
        (r"C:\x\a.pdf\", "path must name a file ending in .pdf"),
        (r"C:\x\a.txt", "path must name a file ending in .pdf"),
        (r"\\server\share\", "path must name a file ending in .pdf"),
        (
            r"\\server\share\.pdf",
            "path must name a file ending in .pdf",
        ),
    ] {
        let got = w.exec("page.exportPdf", json!({ "path": path }), Call::ui());
        let Err(e) = got else {
            return Err(format!("expected refusal for {path:?}, got {got:?}").into());
        };
        assert_eq!(e.code, ErrorCode::BadParams, "{path:?}");
        assert_eq!(e.message, want_msg, "{path:?}");
    }
    assert_eq!(w.web.saved.len(), before);
    Ok(())
}

#[test]
fn with_a_path_the_save_waits_for_page_saved() -> Res<()> {
    let mut w = W::new()?;
    let a = w.page()?;
    let reply = w.pending("page.exportPdf", json!({ "path": "/tmp/Lighthouse.pdf" }))?;
    assert_eq!(
        w.web.saved,
        [(a, SaveKind::Pdf, "/tmp/Lighthouse.pdf".to_owned())]
    );
    assert!(
        w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::Timer { after_ms: 35_000, reply: r } if *r == reply))
    );
    assert!(w.answers(reply).is_empty());
    w.web_event(WebEvent::PageSaved {
        reply,
        value: Ok(12_345),
    })?;
    assert_eq!(w.answers(reply), [&Ok(json!({ "bytes": 12_345 }))]);
    // The timer that fires after is ignored.
    w.web_event(WebEvent::TimerFired { reply })?;
    assert_eq!(w.answers(reply).len(), 1);

    // A failure answers the web engine's reason.
    let reply = w.pending("page.savePage", json!({ "path": "/tmp/L.webarchive" }))?;
    w.web_event(WebEvent::PageSaved {
        reply,
        value: Err("the folder is not there".to_owned()),
    })?;
    let answers = w.answers(reply);
    let [Err(e)] = answers.as_slice() else {
        return Err(format!("want one error, got {answers:?}").into());
    };
    assert_eq!(
        (e.code, e.message.as_str()),
        (ErrorCode::WebEngine, "the folder is not there")
    );
    Ok(())
}

/// P3e F1 (PT-3): a tab whose view goes (it sleeps) fails its save at once, as a close does; the
/// web engine's late answer finds nothing.
#[test]
fn a_save_whose_view_goes_fails_at_once() -> Res<()> {
    let mut w = W::new()?;
    let saved = w.page()?;
    let reply = w.pending(
        "page.exportPdf",
        json!({ "id": saved.0, "path": "/tmp/a.pdf" }),
    )?;
    let _other = w.page()?;
    w.exec(
        "tabs.memoryPressure",
        json!({ "level": "critical" }),
        Call::internal(),
    )?;
    let life = w.engine.snapshot().strip.get(saved).ok_or("no tab")?.life;
    assert_eq!(life, Life::Sleeping);
    let answers = w.answers(reply);
    let [Err(e)] = answers.as_slice() else {
        return Err(format!("want one error, got {answers:?}").into());
    };
    assert_eq!(e.code, ErrorCode::NotFound);
    w.web_event(WebEvent::PageSaved {
        reply,
        value: Ok(1),
    })?;
    w.web_event(WebEvent::TimerFired { reply })?;
    assert_eq!(w.answers(reply).len(), 1);
    Ok(())
}

/// The engine's backstop is past the web engine's own timeout (`SAVE_TIMEOUT_MS`, after which it
/// answers and never writes), so the engine never says `Timeout` while the web engine may still
/// write.
#[test]
fn a_save_nobody_answers_times_out_after_the_web_engines_own_timeout() -> Res<()> {
    const { assert!(cmds::SAVE_BACKSTOP_MS > cmds::SAVE_TIMEOUT_MS) };
    let mut w = W::new()?;
    w.page()?;
    let reply = w.pending("page.exportPdf", json!({ "path": "/tmp/a.pdf" }))?;
    let timer = w
        .web
        .applied
        .iter()
        .find_map(|e| match e {
            Effect::Timer { after_ms, reply: r } if *r == reply => Some(*after_ms),
            _ => None,
        })
        .ok_or("no timer")?;
    assert_eq!(timer, 35_000);
    w.web_event(WebEvent::TimerFired { reply })?;
    let answers = w.answers(reply);
    let [Err(e)] = answers.as_slice() else {
        return Err(format!("want a timeout, got {answers:?}").into());
    };
    assert_eq!(e.code, ErrorCode::Timeout);
    // A late answer finds nothing to answer.
    w.web_event(WebEvent::PageSaved {
        reply,
        value: Ok(1),
    })?;
    assert_eq!(w.answers(reply).len(), 1);
    Ok(())
}

#[test]
fn a_save_the_web_engine_refuses_fails_at_once() -> Res<()> {
    let mut w = W::new()?;
    w.page()?;
    w.web.fail_next = Some(WebError::new("tab 1 has no view"));
    let reply = w.pending("page.exportPdf", json!({ "path": "/tmp/a.pdf" }))?;
    let answers = w.answers(reply);
    let [Err(e)] = answers.as_slice() else {
        return Err(format!("want a failure at once, got {answers:?}").into());
    };
    assert_eq!(e.code, ErrorCode::WebEngine);
    Ok(())
}

#[test]
fn two_saves_at_once_each_get_their_answer_and_a_close_fails_them() -> Res<()> {
    let mut w = W::new()?;
    let a = w.page()?;
    // The fake answers each save into `answers` (`answering_saves`).
    w.web.save_bytes = Some(7);
    let one = w.pending("page.exportPdf", json!({ "path": "/tmp/1.pdf" }))?;
    let two = w.pending("page.savePage", json!({ "path": "/tmp/2.webarchive" }))?;
    let saved = std::mem::take(&mut w.web.answers);
    assert_eq!(saved.len(), 2);
    for e in saved.into_iter().rev() {
        w.web_event(e)?;
    }
    assert_eq!(w.answers(one), [&Ok(json!({ "bytes": 7 }))]);
    assert_eq!(w.answers(two), [&Ok(json!({ "bytes": 7 }))]);
    // A save whose tab closes is failed then, not at the timeout.
    let three = w.pending("page.exportPdf", json!({ "path": "/tmp/3.pdf" }))?;
    w.web.answers.clear();
    w.ui("tab.close", json!({ "id": a.0 }))?;
    let answers = w.answers(three);
    let [Err(e)] = answers.as_slice() else {
        return Err(format!("want a failure, got {answers:?}").into());
    };
    assert_eq!(e.code, ErrorCode::NotFound);
    Ok(())
}

// ---- tab.stop -----------------------------------------------------------------------------------

#[test]
fn stop_on_a_loading_tab_stops_it_and_its_load_finished_ends_it() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": PAGE }))?;
    assert!(w.loading(a)?);
    w.ui("tab.stop", json!({}))?;
    assert_eq!(w.web.stopped, [a]);
    // The web engine ends the load (WebKit's cancel), and the tab is not loading any more.
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert!(!w.loading(a)?);
    // An idle tab: nothing is sent.
    w.ui("tab.stop", json!({ "id": a.0 }))?;
    assert_eq!(w.web.stopped, [a]);
    // A script may stop a tab too; an unknown one is NotFound.
    w.ui("tab.reload", json!({}))?;
    assert!(w.loading(a)?);
    w.exec("tab.stop", json!({ "id": a.0 }), Call::script())?;
    assert_eq!(w.web.stopped, [a, a]);
    let got = w.exec("tab.stop", json!({ "id": 99 }), Call::script());
    assert_eq!(code(got)?, ErrorCode::NotFound);
    Ok(())
}

#[test]
fn a_wait_on_a_stopped_load_answers() -> Res<()> {
    let mut w = W::with_state(BrowserState {
        world_is_test: true,
        ..BrowserState::default()
    })?;
    let a = w.open(json!({ "url": PAGE }))?;
    let wait = match w.exec(
        "tab.wait",
        json!({ "id": a.0, "timeout_ms": 5_000 }),
        Call::script(),
    )? {
        Outcome::Pending(r) => r,
        Outcome::Ready(v) => return Err(format!("not waiting: {v}").into()),
    };
    w.ui("tab.stop", json!({}))?;
    w.web_event(WebEvent::LoadFinished { tab: a })?;
    assert_eq!(w.answers(wait), [&Ok(Value::Null)]);
    Ok(())
}

#[test]
fn a_script_on_a_real_world_cannot_stop_a_private_tab() -> Res<()> {
    let mut w = W::new()?;
    let p = w.open(json!({ "url": PAGE, "private": true }))?;
    let got = w.exec("tab.stop", json!({ "id": p.0 }), Call::script());
    assert_eq!(code(got)?, ErrorCode::NotFound);
    assert!(w.web.stopped.is_empty());
    Ok(())
}
