//! Reading mode (F9, inv #13) through `Engine::execute` and `Engine::on_web_event`, with the real
//! registry and the fakes of `emblem-testkit`: `reader.toggle` asks the page for its HTML (an
//! isolated-world eval that is `Pending` with a timeout), extracts the article, and opens a reader
//! tab right after the page's tab; the reader tab is a web-view tab (never `Life::Internal`) that
//! keeps its page in memory, sleeps and wakes under R1, and is not in the session or the history.
//!
//! Every step checks that the state tells the truth about the web views (R1) and that the engine
//! refused no effect for an internal page or a reading view out of place.

use std::error::Error;
use std::sync::Arc;

use emblem_domain::{BrowserState, Life, Tab, TabOrigin};
use emblem_engine::{
    Call, Effect, Engine, EngineError, INTERNAL_PAGE_REFUSED, Outcome, READER_VIEW_REFUSED,
    Registry, WebEvent, cmds,
};
use emblem_primitives::{ErrorCode, ReplyId, SiteUrl, TabId};
use emblem_store::Record;
use emblem_testkit::{FakeClock, FakeHost, FakeStopwatch, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const MIN: u64 = 60_000;
const SLEEP_AFTER: u64 = 15 * MIN;

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
    clock: Arc<FakeClock>,
}

impl W {
    fn new() -> Res<W> {
        W::with_state(BrowserState::default())
    }

    fn test_world() -> Res<W> {
        W::with_state(BrowserState {
            world_is_test: true,
            ..BrowserState::default()
        })
    }

    /// A world whose extractions are bounded by `stopwatch` (budgets spent by a count, not time).
    fn with_stopwatch(stopwatch: Arc<FakeStopwatch>) -> Res<W> {
        let mut w = W::new()?;
        let engine = std::mem::replace(
            &mut w.engine,
            Engine::new(
                Registry::build(cmds::all())?,
                BrowserState::default(),
                w.clock.clone(),
            ),
        );
        w.engine = engine.with_stopwatch(stopwatch);
        Ok(w)
    }

    fn with_state(state: BrowserState) -> Res<W> {
        let clock = Arc::new(FakeClock::new(0));
        Ok(W {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock.clone()),
            web: FakeWeb::new(),
            host: FakeHost::new(),
            clock,
        })
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    fn tab(&self, id: TabId) -> Res<&Tab> {
        Ok(self
            .state()
            .strip
            .get(id)
            .ok_or_else(|| format!("no tab {}", id.0))?)
    }

    fn ids(&self) -> Vec<u64> {
        self.state().strip.tabs.iter().map(|t| t.id.0).collect()
    }

    /// R1 and the reading view's own rules, after every step.
    fn check(&self) -> Result<(), EngineError> {
        let mut in_state: Vec<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.life.has_view())
            .map(|t| t.id)
            .collect();
        in_state.sort();
        let internal_with_view: Vec<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.life == Life::Internal && t.life.has_view())
            .map(|t| t.id)
            .collect();
        let wrong: Vec<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.life.has_view() != t.surface.is_some())
            .map(|t| t.id)
            .collect();
        // A reader tab is a web-view tab: its URL says `emblem://reader` and its life is never
        // `Internal`. Every other `emblem:` tab is the window's.
        let misfiled: Vec<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| {
                t.url.as_ref().is_some_and(SiteUrl::is_internal)
                    != (t.life == Life::Internal || t.is_reader())
            })
            .map(|t| t.id)
            .collect();
        // Every kept page belongs to a reader tab that is there.
        let orphans: Vec<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .filter(|t| t.is_reader() != self.state().readers.of_tab(t.id).is_some())
            .map(|t| t.id)
            .collect();
        let refused: Vec<&EngineError> = self
            .engine
            .last_effect_errors()
            .iter()
            .filter(|e| {
                e.message.starts_with(INTERNAL_PAGE_REFUSED)
                    || e.message.starts_with(READER_VIEW_REFUSED)
            })
            .collect();
        if in_state != self.web.live()
            || !self.web.overwritten.is_empty()
            || !internal_with_view.is_empty()
            || !wrong.is_empty()
            || !misfiled.is_empty()
            || !orphans.is_empty()
            || !refused.is_empty()
        {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!(
                    "state {in_state:?} vs web {:?}, made over {:?}, internal with view \
                     {internal_with_view:?}, surface/life {wrong:?}, misfiled {misfiled:?}, \
                     orphan readers {orphans:?}, refused {refused:?}",
                    self.web.live(),
                    self.web.overwritten
                ),
            ));
        }
        Ok(())
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Outcome<Value>, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.check()?;
        out
    }

    fn ready(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        match self.exec(id, params, call)? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.ready(id, params, Call::ui())
    }

    fn internal(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.ready(id, params, Call::internal())
    }

    fn pending(&mut self, id: &str, params: Value, call: Call) -> Result<ReplyId, EngineError> {
        match self.exec(id, params, call)? {
            Outcome::Pending(r) => Ok(r),
            Outcome::Ready(v) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("expected Pending, got Ready({v})"),
            )),
        }
    }

    fn web_event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        let out = self.engine.on_web_event(e, &mut self.web, &mut self.host);
        self.check()?;
        out
    }

    /// `tab.new` from the window, loaded: the id.
    fn open(&mut self, url: &str, background: bool) -> Res<TabId> {
        let out = self.ui("tab.new", json!({ "url": url, "background": background }))?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    /// The answer the host got for `reply`: exactly one.
    fn answer(&self, reply: ReplyId) -> Res<&Result<Value, EngineError>> {
        let all: Vec<_> = self
            .host
            .replies
            .iter()
            .filter(|(r, _)| *r == reply)
            .map(|(_, v)| v)
            .collect();
        match all.as_slice() {
            [one] => Ok(one),
            other => Err(format!("{} answers for reply {}", other.len(), reply.0).into()),
        }
    }

    fn answers_to(&self, reply: ReplyId) -> usize {
        self.host
            .replies
            .iter()
            .filter(|(r, _)| *r == reply)
            .count()
    }

    /// The script `reader.toggle` sent to the page of `tab`, and the reply it waits on.
    fn asked(&self, tab: TabId) -> Option<(&str, ReplyId)> {
        self.web.applied.iter().rev().find_map(|e| match e {
            Effect::Eval {
                tab: t,
                script,
                reply,
                ..
            } if *t == tab => Some((script.as_str(), *reply)),
            _ => None,
        })
    }

    /// The reading views made, in order: (tab, base URL, html).
    fn reader_views(&self) -> Vec<(TabId, String, String)> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::CreateReaderView { tab, source, html } => {
                    Some((*tab, source.as_str().to_owned(), html.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// A page loaded in tab `tab` is toggled, the page answers with `text`: the final answer.
    fn toggle_with(&mut self, tab: TabId, text: &str) -> Res<Result<Value, EngineError>> {
        let reply = self.pending("reader.toggle", json!({ "id": tab.0 }), Call::ui())?;
        let (_, asked) = self.asked(tab).ok_or("no eval was sent")?;
        assert_eq!(asked, reply);
        self.web_event(WebEvent::EvalResult {
            reply,
            value: Ok(text.to_owned()),
        })?;
        Ok(self.answer(reply)?.clone())
    }
}

const PAGE_URL: &str = "https://harbor.example/2026/lighthouse";

/// What the page's script answers: its address, a line break, its HTML.
fn page(url: &str, html: &str) -> String {
    format!("{url}\n{html}")
}

fn paragraph(n: usize) -> String {
    format!(
        "<p>Paragraph number {n} of the article is a sentence of a decent length, written so that \
         the extractor counts it as prose and the article as an article.</p>"
    )
}

fn article_html(title: &str) -> String {
    let body: String = (1..=4).map(paragraph).collect();
    format!(
        "<html><head><title>{title} | Site</title></head><body><nav><a href=\"/\">Home</a></nav>\
         <article><h1>{title}</h1>{body}</article><footer>Footer</footer></body></html>"
    )
}

fn error_code(r: &Result<Value, EngineError>) -> Option<ErrorCode> {
    r.as_ref().err().map(|e| e.code)
}

fn opened_id(r: &Result<Value, EngineError>) -> Res<TabId> {
    match r {
        Ok(v) => Ok(serde_json::from_value(v["id"].clone())?),
        Err(e) => Err(format!("the toggle failed: {e}").into()),
    }
}

// ---- opening the reader -----------------------------------------------------------------------

#[test]
fn toggle_opens_a_reader_tab_after_its_source_selected() -> Res<()> {
    let mut w = W::new()?;
    let first = w.open("https://first.example/", false)?;
    let source = w.open(PAGE_URL, false)?;
    let last = w.open("https://last.example/", true)?;
    w.ui("tab.select", json!({ "id": source.0 }))?;
    assert_eq!(w.ids(), [first.0, source.0, last.0]);

    // The page is asked for its HTML in the isolated world, with a timer on the same reply.
    let reply = w.pending("reader.toggle", json!({}), Call::ui())?;
    let (script, asked) = w.asked(source).ok_or("no eval")?;
    assert_eq!(asked, reply);
    assert!(
        script.contains("document.documentElement.outerHTML"),
        "{script}"
    );
    assert!(
        script.contains("2000000"),
        "the cap is in the script: {script}"
    );
    assert!(
        w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::Timer { reply: r, .. } if *r == reply))
    );
    // Nothing happens to the tabs until the page answers.
    assert_eq!(w.ids(), [first.0, source.0, last.0]);
    assert!(w.answers_to(reply) == 0);

    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(page(PAGE_URL, &article_html("The Quiet Lighthouse"))),
    })?;
    let reader = opened_id(w.answer(reply)?)?;

    // Right after the source, selected, a web-view tab at the reader address with the article's
    // title.
    assert_eq!(w.ids(), [first.0, source.0, reader.0, last.0]);
    assert_eq!(w.state().strip.selected, Some(reader));
    let tab = w.tab(reader)?;
    assert_eq!(
        tab.url,
        Some(SiteUrl::parse(&format!(
            "emblem://reader?tab={}",
            source.0
        ))?)
    );
    assert_eq!(tab.title, "The Quiet Lighthouse");
    assert_eq!(tab.life, Life::Active);
    assert!(tab.is_reader() && tab.surface.is_some());
    assert!(!tab.private);
    assert_eq!(tab.origin, TabOrigin::User);
    // The source went to the background with its view (R1 allows it).
    assert_eq!(w.tab(source)?.life, Life::Background);

    // The view: made once, for the reader tab, from the generated page, with the page's own
    // address as its base.
    let views = w.reader_views();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].0, reader);
    assert_eq!(views[0].1, PAGE_URL);
    assert!(views[0].2.contains("<h1>The Quiet Lighthouse</h1>"));
    assert!(views[0].2.contains("Paragraph number 3"));
    assert!(views[0].2.contains("default-src 'none'"));
    assert!(!views[0].2.contains("Footer") && !views[0].2.contains("Home"));
    // The page is kept for the tab: it is what wakes it.
    let kept = w.state().readers.of_tab(reader).ok_or("no kept page")?;
    assert_eq!(
        (kept.source, kept.html.as_str()),
        (source, views[0].2.as_str())
    );
    // And no plain view was made for the reader address.
    assert!(!w.web.applied.iter().any(|e| matches!(
        e,
        Effect::CreateView { tab, .. } if *tab == reader
    )));
    Ok(())
}

#[test]
fn the_reader_is_not_a_visit_not_an_icon_and_not_the_sessions() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let ans = w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?;
    let reader = opened_id(&ans)?;
    let history_before = w.state().history.entries.len();
    let writes_before = w.host.persisted.len();

    // What the web view reports about its page is the page's, not the reader tab's: the source's
    // address, its title, its links. None of it changes the tab.
    w.web_event(WebEvent::Committed {
        tab: reader,
        url: SiteUrl::parse(PAGE_URL)?,
    })?;
    w.web_event(WebEvent::Title {
        tab: reader,
        title: "A title from the web view".to_owned(),
    })?;
    w.web_event(WebEvent::IconLinks {
        tab: reader,
        page: SiteUrl::parse(PAGE_URL)?,
        links: vec![],
    })?;
    w.web_event(WebEvent::LoadFinished { tab: reader })?;
    let tab = w.tab(reader)?;
    assert!(tab.is_reader(), "{:?}", tab.url);
    assert_eq!(tab.title, "Lighthouse");
    assert!(!tab.loading);
    assert_eq!(w.state().history.entries.len(), history_before, "no visit");
    assert!(
        !w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::FetchIcon { .. })),
        "no icon fetch"
    );
    assert!(w.host.persisted.len() >= writes_before);

    // The session never holds the reader address, whatever was written.
    for record in &w.host.persisted {
        if let Record::Session(doc) = record {
            let text = serde_json::to_string(doc)?;
            assert!(!text.contains("emblem://reader"), "{text}");
        }
    }
    Ok(())
}

#[test]
fn a_second_toggle_from_the_source_selects_the_open_reader() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?)?;
    w.ui("tab.select", json!({ "id": source.0 }))?;
    let evals = w
        .web
        .applied
        .iter()
        .filter(|e| matches!(e, Effect::Eval { .. }))
        .count();
    let tabs = w.ids();

    // Same page: no new eval, no second tab: the reader is selected.
    let out = w.ui("reader.toggle", json!({ "id": source.0 }))?;
    assert_eq!(out, json!({ "id": reader.0 }));
    assert_eq!(w.state().strip.selected, Some(reader));
    assert_eq!(w.ids(), tabs);
    assert_eq!(
        w.web
            .applied
            .iter()
            .filter(|e| matches!(e, Effect::Eval { .. }))
            .count(),
        evals
    );
    assert_eq!(w.reader_views().len(), 1);
    Ok(())
}

#[test]
fn toggling_a_source_that_moved_on_reads_the_new_page_into_the_same_place() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let old = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Old Article")))?)?;
    w.ui("tab.select", json!({ "id": source.0 }))?;
    // The source goes to another page.
    let next = "https://harbor.example/2026/other";
    w.web_event(WebEvent::Committed {
        tab: source,
        url: SiteUrl::parse(next)?,
    })?;

    let fresh = opened_id(&w.toggle_with(source, &page(next, &article_html("New Article")))?)?;
    assert_ne!(fresh, old);
    // One reader per source: the old one is closed, the new one is right after the source.
    assert_eq!(w.ids(), [source.0, fresh.0]);
    assert_eq!(w.tab(fresh)?.title, "New Article");
    assert_eq!(w.state().readers.len(), 1);
    assert_eq!(
        w.state().readers.of_source(source).map(|p| p.tab),
        Some(fresh)
    );
    assert!(w.web.destroyed.contains(&old));
    assert_eq!(w.reader_views().len(), 2);
    Ok(())
}

#[test]
fn a_reader_of_a_background_source_goes_right_after_it() -> Res<()> {
    let mut w = W::test_world()?;
    let source = w.open(PAGE_URL, false)?;
    let other = w.open("https://other.example/", false)?;
    w.ui("tab.select", json!({ "id": other.0 }))?;
    // A script (a test world's) reads a page that is not the selected one.
    let reply = w.pending(
        "reader.toggleForTest",
        json!({ "id": source.0 }),
        Call::script(),
    )?;
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(page(PAGE_URL, &article_html("Lighthouse"))),
    })?;
    let reader = opened_id(w.answer(reply)?)?;
    assert_eq!(w.ids(), [source.0, reader.0, other.0]);
    // A script's call never takes the selection: the person stays where they were. The reader is a
    // background tab with its view, last used now (it does not sleep at the next tick).
    assert_eq!(w.state().strip.selected, Some(other));
    assert_eq!(w.tab(reader)?.life, Life::Background);
    assert!(w.tab(reader)?.surface.is_some());
    Ok(())
}

// ---- when there is no reader ------------------------------------------------------------------

#[test]
fn no_article_gives_unavailable() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let tabs = w.ids();
    let links = "<html><body><p><a href=\"/a\">A page of nothing but links, one after another, each a link</a></p></body></html>";
    let ans = w.toggle_with(source, &page(PAGE_URL, links))?;
    assert_eq!(error_code(&ans), Some(ErrorCode::Unavailable), "{ans:?}");
    assert_eq!(w.ids(), tabs);
    assert!(w.reader_views().is_empty());
    assert!(w.state().readers.is_empty());
    Ok(())
}

#[test]
fn too_large_and_other_markers_are_unavailable() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    for text in [
        "!too-large",
        "!empty",
        "!anything",
        "",
        "no newline, no address",
    ] {
        let ans = w.toggle_with(source, text)?;
        assert_eq!(
            error_code(&ans),
            Some(ErrorCode::Unavailable),
            "{text:?}: {ans:?}"
        );
    }
    // The script's address must be a web page's.
    for bad in ["emblem://settings", "about:blank", "file:///x", "not a url"] {
        let ans = w.toggle_with(source, &page(bad, &article_html("T")))?;
        assert_eq!(
            error_code(&ans),
            Some(ErrorCode::Unavailable),
            "{bad}: {ans:?}"
        );
    }
    assert_eq!(w.ids(), [source.0]);
    // A page over the cap that the script let through is refused here too.
    let huge = "x".repeat(emblem_domain::reader::MAX_HTML_CHARS + 1);
    let ans = w.toggle_with(source, &page(PAGE_URL, &huge))?;
    assert_eq!(error_code(&ans), Some(ErrorCode::Unavailable));
    Ok(())
}

#[test]
fn a_page_error_is_a_web_engine_error() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reply = w.pending("reader.toggle", json!({}), Call::ui())?;
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Err("TypeError: x is not a function".to_owned()),
    })?;
    assert_eq!(error_code(w.answer(reply)?), Some(ErrorCode::WebEngine));
    assert_eq!(w.ids(), [source.0]);
    Ok(())
}

#[test]
fn a_timeout_is_a_timeout_and_a_late_answer_is_dropped() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reply = w.pending("reader.toggle", json!({}), Call::ui())?;
    w.web_event(WebEvent::TimerFired { reply })?;
    assert_eq!(error_code(w.answer(reply)?), Some(ErrorCode::Timeout));
    // The page answers after all: nothing is opened, nothing is answered twice.
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(page(PAGE_URL, &article_html("Late"))),
    })?;
    assert_eq!(w.answers_to(reply), 1);
    assert_eq!(w.ids(), [source.0]);
    // And the other way round: an answer, then the timer, answers once.
    let reply = w.pending("reader.toggle", json!({}), Call::ui())?;
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(page(PAGE_URL, &article_html("On time"))),
    })?;
    w.web_event(WebEvent::TimerFired { reply })?;
    assert_eq!(w.answers_to(reply), 1);
    assert_eq!(w.ids().len(), 2);
    Ok(())
}

// ---- a reply that is out of date ----------------------------------------------------------------

#[test]
fn a_reply_after_the_page_moved_on_is_dropped() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reply = w.pending("reader.toggle", json!({}), Call::ui())?;
    // The page redirected itself before the answer: the answer is of another document.
    w.web_event(WebEvent::Committed {
        tab: source,
        url: SiteUrl::parse("https://harbor.example/elsewhere")?,
    })?;
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(page(
            "https://harbor.example/elsewhere",
            &article_html("Another"),
        )),
    })?;
    assert_eq!(error_code(w.answer(reply)?), Some(ErrorCode::NotFound));
    assert_eq!(w.ids(), [source.0]);
    assert!(w.state().readers.is_empty());
    Ok(())
}

#[test]
fn a_reply_after_the_person_navigated_is_dropped() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reply = w.pending("reader.toggle", json!({}), Call::ui())?;
    w.ui(
        "tab.navigate",
        json!({ "id": source.0, "url": "https://x.example/" }),
    )?;
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(page(PAGE_URL, &article_html("Old page"))),
    })?;
    assert_eq!(error_code(w.answer(reply)?), Some(ErrorCode::NotFound));
    assert_eq!(w.ids(), [source.0]);
    Ok(())
}

#[test]
fn a_reply_for_a_tab_that_closed_or_crashed_is_an_error_and_opens_nothing() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(PAGE_URL, false)?;
    let reply = w.pending("reader.toggle", json!({}), Call::ui())?;
    w.ui("tab.close", json!({ "id": a.0 }))?;
    assert_eq!(error_code(w.answer(reply)?), Some(ErrorCode::NotFound));
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(page(PAGE_URL, &article_html("Closed"))),
    })?;
    assert_eq!(w.answers_to(reply), 1);
    assert!(w.reader_views().is_empty());

    let b = w.open(PAGE_URL, false)?;
    let reply = w.pending("reader.toggle", json!({ "id": b.0 }), Call::ui())?;
    w.web_event(WebEvent::ContentCrashed { tab: b })?;
    assert_eq!(error_code(w.answer(reply)?), Some(ErrorCode::WebEngine));
    assert!(w.reader_views().is_empty());
    Ok(())
}

// ---- what cannot be read -----------------------------------------------------------------------

#[test]
fn refused_up_front_nothing_is_asked() -> Res<()> {
    let mut w = W::new()?;
    // An internal page, a blank tab, a web page that is not http(s), a tab with no view.
    let history = w.ui("page.open", json!({ "page": "history" }))?;
    let history: TabId = serde_json::from_value(history["id"].clone())?;
    let blank = w.open("about:blank", false)?;
    let file = w.open("file:///tmp/a.html", false)?;
    let none = w.ui("tab.new", json!({}))?;
    let none: TabId = serde_json::from_value(none["id"].clone())?;
    let record = w.open("https://record.example/", false)?;
    w.clock.set(SLEEP_AFTER);
    // `record` is selected last; put the others to sleep to get a tab with no view.
    let sleeper = w.open("https://sleeper.example/", true)?;
    w.clock.set(SLEEP_AFTER * 2);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.tab(sleeper)?.life, Life::Sleeping);
    let evals = w
        .web
        .applied
        .iter()
        .filter(|e| matches!(e, Effect::Eval { .. }))
        .count();
    let applied = w.web.applied.len();

    for tab in [history, blank, file, none, sleeper] {
        let r = w.exec("reader.toggle", json!({ "id": tab.0 }), Call::ui());
        assert_eq!(
            r.err().map(|e| e.code),
            Some(ErrorCode::Unavailable),
            "tab {}",
            tab.0
        );
    }
    assert_eq!(w.web.applied.len(), applied, "no effect for a refused tab");
    assert_eq!(
        w.web
            .applied
            .iter()
            .filter(|e| matches!(e, Effect::Eval { .. }))
            .count(),
        evals
    );
    // A tab that is not there.
    let r = w.exec("reader.toggle", json!({ "id": 999 }), Call::ui());
    assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::NotFound));
    // The one tab that is a web page with a view is fine.
    assert!(
        w.pending("reader.toggle", json!({ "id": record.0 }), Call::ui())
            .is_ok()
    );
    Ok(())
}

#[test]
fn only_the_window_toggles_and_a_script_only_in_a_test_world() -> Res<()> {
    let mut w = W::new()?;
    let _ = w.open(PAGE_URL, false)?;
    // `reader.toggle` is the window's.
    let r = w.exec("reader.toggle", json!({}), Call::script());
    assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::SurfaceDenied));
    // The test wrapper is refused outside a test world, before anything is asked.
    let before = w.web.applied.len();
    let r = w.exec("reader.toggleForTest", json!({}), Call::script());
    assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::Unavailable));
    assert_eq!(w.web.applied.len(), before);
    // And it is not the window's.
    let r = w.exec("reader.toggleForTest", json!({}), Call::ui());
    assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::SurfaceDenied));
    // The continuation is nobody's but the engine's.
    for call in [Call::ui(), Call::script()] {
        let r = w.exec(
            "reader.finish",
            json!({ "tab": 1, "navs": 0, "select": true, "text": "!x" }),
            call,
        );
        assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::SurfaceDenied));
    }
    Ok(())
}

#[test]
fn typing_a_reader_address_never_makes_an_empty_reader() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(PAGE_URL, false)?;
    let tabs = w.ids();
    // Whatever way an address gets in: a new tab, a navigation, the address field.
    for r in [
        w.ui("tab.new", json!({ "url": "emblem://reader?tab=1" })),
        w.ui(
            "tab.navigate",
            json!({ "id": a.0, "url": "emblem://reader?tab=1" }),
        ),
        w.ui(
            "tab.navigate",
            json!({ "id": a.0, "url": "emblem://reader?tab=77" }),
        ),
    ] {
        assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::Unavailable));
    }
    let typed = w.ui("field.submit", json!({ "text": "emblem://reader?tab=1" }));
    assert!(typed.is_err(), "{typed:?}");
    assert_eq!(w.ids(), tabs);
    assert!(w.state().readers.is_empty());
    // A reader address with no tab is no page at all.
    let r = w.ui("tab.new", json!({ "url": "emblem://reader" }));
    assert_eq!(r.err().map(|e| e.code), Some(ErrorCode::BadParams));
    Ok(())
}

// ---- toggling off -------------------------------------------------------------------------------

#[test]
fn toggling_a_reader_closes_it_and_selects_its_source() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let other = w.open("https://other.example/", true)?;
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?)?;
    assert_eq!(w.state().strip.selected, Some(reader));
    assert_eq!(w.ids(), [source.0, reader.0, other.0]);

    let out = w.ui("reader.toggle", json!({}))?;
    assert_eq!(out, json!({ "id": source.0 }));
    assert_eq!(w.ids(), [source.0, other.0]);
    assert_eq!(w.state().strip.selected, Some(source));
    assert_eq!(w.tab(source)?.life, Life::Active);
    // The reader's view and its kept page are gone, and it is not brought back by ⇧⌘T.
    assert!(w.web.destroyed.contains(&reader));
    assert!(w.state().readers.is_empty());
    assert!(w.state().strip.closed.is_empty());
    assert_eq!(
        w.ui("tab.reopen", json!({})).err().map(|e| e.code),
        Some(ErrorCode::Unavailable)
    );
    Ok(())
}

#[test]
fn toggling_a_reader_whose_source_is_gone_selects_the_neighbour() -> Res<()> {
    let mut w = W::new()?;
    let left = w.open("https://left.example/", false)?;
    let source = w.open(PAGE_URL, false)?;
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?)?;
    w.ui("tab.close", json!({ "id": source.0 }))?;
    // The reader is an article of its own now.
    assert!(w.tab(reader)?.is_reader());
    assert_eq!(w.state().strip.selected, Some(reader));
    w.ui("reader.toggle", json!({ "id": reader.0 }))?;
    assert_eq!(w.ids(), [left.0]);
    assert_eq!(w.state().strip.selected, Some(left));
    Ok(())
}

#[test]
fn closing_a_reader_with_the_close_command_does_the_same() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let _other = w.open("https://other.example/", true)?;
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?)?;
    w.ui("tab.close", json!({}))?;
    assert_eq!(
        w.state().strip.selected,
        Some(source),
        "back to the page that was read"
    );
    assert!(w.state().readers.of_tab(reader).is_none());
    Ok(())
}

// ---- R1: a reader tab sleeps and wakes ---------------------------------------------------------

#[test]
fn a_background_reader_sleeps_and_wakes_from_its_kept_page() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?)?;
    let html = w.state().readers.of_tab(reader).ok_or("kept")?.html.clone();
    // The person goes to the source: the reader is in the background, and sleeps like any tab.
    w.ui("tab.select", json!({ "id": source.0 }))?;
    assert_eq!(w.tab(reader)?.life, Life::Background);
    w.clock.set(SLEEP_AFTER);
    let out = w.internal("tabs.tick", json!({}))?;
    assert_eq!(out, json!({ "slept": [reader.0] }));
    assert_eq!(w.tab(reader)?.life, Life::Sleeping);
    assert!(w.tab(reader)?.surface.is_none());
    assert!(w.web.destroyed.contains(&reader), "its view is destroyed");
    // The page stays: it is what wakes it.
    assert_eq!(
        w.state().readers.of_tab(reader).map(|p| p.html.as_str()),
        Some(html.as_str())
    );

    // Waking is a new reading view from the kept page, never a restored interaction state (which
    // would load the page's address from the network) and never a plain view.
    w.ui("tab.select", json!({ "id": reader.0 }))?;
    assert_eq!(w.tab(reader)?.life, Life::Active);
    assert!(w.web.restored.is_empty(), "{:?}", w.web.restored);
    let views = w.reader_views();
    assert_eq!(views.len(), 2);
    assert_eq!(views[1], (reader, PAGE_URL.to_owned(), html));
    assert!(
        !w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::CreateView { tab, .. } if *tab == reader))
    );
    Ok(())
}

/// #168: a script's `tab.navigate` on a reader tab off screen, asleep, loads the web page now, in a
/// view of its own, as for any other tab.
#[test]
fn a_scripts_navigate_wakes_a_sleeping_reader_as_a_web_page() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?)?;
    w.ui("tab.select", json!({ "id": source.0 }))?;
    w.clock.set(SLEEP_AFTER);
    w.internal("tabs.tick", json!({}))?;
    assert_eq!(w.tab(reader)?.life, Life::Sleeping);
    let readers = w.reader_views().len();
    w.ready(
        "tab.navigate",
        json!({ "id": reader.0, "url": "https://c.example/" }),
        Call::script(),
    )?;
    assert_eq!(w.tab(reader)?.life, Life::Background);
    assert!(!w.tab(reader)?.is_reader());
    assert_eq!(w.state().strip.selected, Some(source));
    assert_eq!(w.reader_views().len(), readers, "no reading view");
    assert!(matches!(
        w.web.applied.last(),
        Some(Effect::CreateView { tab, url: Some(_), .. }) if *tab == reader
    ));
    Ok(())
}

#[test]
fn critical_memory_pressure_sleeps_a_reader_too() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?)?;
    w.ui("tab.select", json!({ "id": source.0 }))?;
    w.internal("tabs.memoryPressure", json!({ "level": "critical" }))?;
    assert_eq!(w.tab(reader)?.life, Life::Sleeping);
    assert_eq!(w.tab(source)?.life, Life::Active);
    assert_eq!(w.web.live(), [source]);
    Ok(())
}

#[test]
fn a_crashed_reader_is_not_reloaded_into_a_loop_and_wakes_from_its_page() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?)?;
    w.web_event(WebEvent::ContentCrashed { tab: reader })?;
    // R5: no automatic reload of a view the web engine cannot reload (it refuses every navigation
    // after the first): the tab rests as crashed, its view destroyed, its page kept.
    assert!(matches!(w.tab(reader)?.life, Life::Crashed { .. }));
    assert!(
        !w.web
            .applied
            .iter()
            .any(|e| matches!(e, Effect::Reload { tab } if *tab == reader))
    );
    assert!(w.state().readers.of_tab(reader).is_some());
    // The person asks for it again (reload, or selecting it): a new reading view.
    w.ui("tab.reload", json!({ "id": reader.0 }))?;
    assert_eq!(w.tab(reader)?.life, Life::Active);
    assert_eq!(w.reader_views().len(), 2);
    Ok(())
}

// ---- a reader tab is not navigated, reloaded or moved through history -------------------------

#[test]
fn reload_back_and_forward_in_a_reader_do_nothing() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?)?;
    let applied = w.web.applied.len();
    for id in ["tab.reload", "tab.back", "tab.forward"] {
        w.ui(id, json!({ "id": reader.0 }))?;
    }
    assert_eq!(
        w.web.applied.len(),
        applied,
        "nothing reaches the reading view"
    );
    assert!(w.tab(reader)?.is_reader());
    Ok(())
}

#[test]
fn going_to_a_web_page_from_a_reader_makes_it_an_ordinary_tab() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?)?;
    w.ui(
        "tab.navigate",
        json!({ "id": reader.0, "url": "https://new.example/" }),
    )?;
    let tab = w.tab(reader)?;
    assert!(!tab.is_reader());
    assert_eq!(tab.url, Some(SiteUrl::parse("https://new.example/")?));
    // A new, plain view of the page: the reading view is gone with its kept page.
    assert!(w.web.destroyed.contains(&reader));
    assert!(w.state().readers.is_empty());
    assert!(w.web.applied.iter().any(|e| matches!(
        e,
        Effect::CreateView { tab, url: Some(u), .. } if *tab == reader && u.as_str() == "https://new.example/"
    )));
    assert_eq!(tab.life, Life::Active);
    Ok(())
}

// ---- private and bench tabs (R4) -------------------------------------------------------------

#[test]
fn a_private_source_gives_a_private_reader_and_nothing_is_written() -> Res<()> {
    let mut w = W::new()?;
    let private = w.ui("tab.newPrivate", json!({}))?;
    let private: TabId = serde_json::from_value(private["id"].clone())?;
    w.ui("tab.navigate", json!({ "id": private.0, "url": PAGE_URL }))?;
    let writes = w.host.persisted.len();
    let reader =
        opened_id(&w.toggle_with(private, &page(PAGE_URL, &article_html("Secret Article")))?)?;
    let tab = w.tab(reader)?;
    assert!(tab.private);
    assert_eq!(tab.persistence(), emblem_domain::Persistence::Never);
    // Not one record for any step of it, and the kept page is memory only.
    assert_eq!(
        w.host.persisted.len(),
        writes,
        "{:?}",
        &w.host.persisted[writes..]
    );
    // Closing it writes nothing either, and nothing of it is remembered.
    w.ui("tab.close", json!({ "id": reader.0 }))?;
    assert_eq!(w.host.persisted.len(), writes);
    assert!(w.state().strip.closed.is_empty());
    assert!(w.state().readers.is_empty());
    Ok(())
}

#[test]
fn a_bench_source_gives_a_bench_reader() -> Res<()> {
    let mut w = W::test_world()?;
    let out = w.ready("tab.new", json!({ "url": PAGE_URL }), Call::script())?;
    let source: TabId = serde_json::from_value(out["id"].clone())?;
    assert_eq!(w.tab(source)?.origin, TabOrigin::Bench);
    let reply = w.pending(
        "reader.toggleForTest",
        json!({ "id": source.0 }),
        Call::script(),
    )?;
    w.web_event(WebEvent::EvalResult {
        reply,
        value: Ok(page(PAGE_URL, &article_html("Bench"))),
    })?;
    let reader = opened_id(w.answer(reply)?)?;
    assert_eq!(w.tab(reader)?.origin, TabOrigin::Bench);
    for record in &w.host.persisted {
        if let Record::Session(doc) = record {
            assert!(!serde_json::to_string(doc)?.contains("emblem://reader"));
        }
    }
    Ok(())
}

// ---- the continuation is the engine's, and tight ------------------------------------------------

#[test]
fn a_page_that_is_the_reader_cannot_be_read_again() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?)?;
    // A stale continuation naming the reader tab (it cannot be one the engine made: the reader tab
    // has a toggle of its own) opens nothing.
    let r = w.exec(
        "reader.finish",
        json!({ "tab": reader.0, "navs": 0, "select": true,
                "text": page(PAGE_URL, &article_html("Again")) }),
        Call::internal(),
    );
    assert!(r.is_err(), "{r:?}");
    assert_eq!(w.ids().len(), 2);
    Ok(())
}

#[test]
fn the_reading_views_base_has_no_credentials() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open("https://user:secret@harbor.example/a", false)?;
    let ans = w.toggle_with(
        source,
        &page(
            "https://user:secret@harbor.example/a",
            &article_html("Lighthouse"),
        ),
    )?;
    let reader = opened_id(&ans)?;
    let views = w.reader_views();
    assert_eq!(views[0].1, "https://harbor.example/a");
    let kept = w.state().readers.of_tab(reader).ok_or("kept")?;
    assert!(!kept.url.has_credentials());
    assert!(!kept.html.contains("secret"));
    Ok(())
}

// ---- fix round 1: the address and the text are capped, the extraction has a time --------------

#[test]
fn an_over_long_address_or_text_is_refused_before_it_is_parsed() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let html = article_html("Lighthouse");
    // An address of 2,048 characters is the longest taken; 2,049 is refused, whatever follows it.
    let long = |n: usize| {
        format!(
            "https://harbor.example/{}",
            "a".repeat(n - "https://harbor.example/".len())
        )
    };
    let at_cap = long(2_048);
    assert_eq!(at_cap.len(), 2_048);
    let ans = w.toggle_with(source, &page(&at_cap, &html))?;
    assert!(ans.is_ok(), "{ans:?}");
    let _ = w.ui("tab.close", json!({}))?;
    for n in [2_049, 100_000, 3_000_000] {
        let ans = w.toggle_with(source, &page(&long(n), &html))?;
        assert_eq!(error_code(&ans), Some(ErrorCode::Unavailable), "{n}");
    }
    // The same text with no line break at all (an address as long as the text): refused too.
    let ans = w.toggle_with(source, &"h".repeat(5_000))?;
    assert_eq!(error_code(&ans), Some(ErrorCode::Unavailable));
    // And a text over the most the script can send (an address and `MAX_HTML_CHARS` characters of
    // up to four bytes) is refused whole.
    let huge = format!(
        "{PAGE_URL}\n{}",
        "\u{1f600}".repeat(emblem_domain::reader::MAX_HTML_CHARS + 1)
    );
    let ans = w.toggle_with(source, &huge)?;
    assert_eq!(error_code(&ans), Some(ErrorCode::Unavailable));
    Ok(())
}

#[test]
fn the_extraction_is_given_a_quarter_of_a_second() -> Res<()> {
    let stopwatch = Arc::new(FakeStopwatch::after(usize::MAX));
    let mut w = W::with_stopwatch(Arc::clone(&stopwatch))?;
    let source = w.open(PAGE_URL, false)?;
    assert_eq!(
        stopwatch.limits(),
        Vec::<u64>::new(),
        "nothing is started until a page answers"
    );
    let ans = w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?;
    assert!(ans.is_ok(), "{ans:?}");
    assert_eq!(stopwatch.limits(), [250]);
    // A page with no article starts one too (the time is for the reading, not for the result).
    let w2_source = w.open("https://other.example/", false)?;
    let _ = w.toggle_with(
        w2_source,
        &page("https://other.example/", "<html><body>x</body></html>"),
    )?;
    assert_eq!(stopwatch.limits(), [250, 250]);
    Ok(())
}

#[test]
fn a_page_read_out_of_time_still_gives_what_was_read() -> Res<()> {
    // A budget that is spent before the first question: the parse reads its first chunk, the walk
    // and the scoring their first slices. The article at the top of a page with 600 KB of junk
    // after it is what comes out; the junk is not read.
    let stopwatch = Arc::new(FakeStopwatch::after(0));
    let mut w = W::with_stopwatch(Arc::clone(&stopwatch))?;
    let source = w.open(PAGE_URL, false)?;
    let html = article_html("Top Of The Page").replace(
        "</body>",
        &format!("{}</body>", "<div><i></i></div>".repeat(35_000)),
    );
    assert!(html.len() > 600_000);
    let reader = opened_id(&w.toggle_with(source, &page(PAGE_URL, &html))?)?;
    assert_eq!(w.tab(reader)?.title, "Top Of The Page");
    let kept = w.state().readers.of_tab(reader).ok_or("kept")?;
    assert!(kept.html.contains("Paragraph number 4"));
    Ok(())
}

#[test]
fn a_reading_view_is_not_duplicated_and_has_no_address_to_copy() -> Res<()> {
    let mut w = W::new()?;
    let source = w.open(PAGE_URL, false)?;
    let toggled = w.toggle_with(source, &page(PAGE_URL, &article_html("Lighthouse")))?;
    let reader = opened_id(&toggled)?;
    assert!(w.state().strip.get(reader).is_some_and(|t| t.is_reader()));
    // The reader tab is selected: it has no page of its own to copy or to name.
    for id in [
        "tab.duplicate",
        "tab.copyAddress",
        "tab.copyCleanLink",
        "page.editing",
    ] {
        let got = w.ui(id, json!({}));
        assert_eq!(error_code(&got), Some(ErrorCode::Unavailable), "{id}");
    }
    // The page it was made from can be.
    let copy = w.ui("tab.duplicate", json!({ "id": source.0 }))?;
    assert!(copy["id"].is_number());
    Ok(())
}

#[test]
fn without_isolated_world_reader_toggle_is_refused_up_front() -> Res<()> {
    // Parity G-13 / B-03: when the web engine declares `isolated_world: false`
    // (`BrowserState::reader_missing`), `reader.toggle` and `reader.toggleForTest` refuse up front
    // without emitting `Effect::Eval` or `Effect::Timer`.
    let mut w = W::with_state(BrowserState {
        reader_missing: true,
        ..BrowserState::default()
    })?;
    let tab = w.open(PAGE_URL, false)?;
    let before = w.web.applied.len();
    let err = w
        .ui("reader.toggle", json!({ "id": tab.0 }))
        .err()
        .ok_or("reader.toggle must be refused when reader_missing is true")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.message, cmds::NO_READER_MESSAGE);
    assert_eq!(
        w.web.applied.len(),
        before,
        "no Effect::Eval or Effect::Timer should be emitted when reader is missing"
    );

    let mut test = W::with_state(BrowserState {
        reader_missing: true,
        world_is_test: true,
        ..BrowserState::default()
    })?;
    let tab = test.open(PAGE_URL, false)?;
    let before = test.web.applied.len();
    let err = test
        .exec(
            "reader.toggleForTest",
            json!({ "id": tab.0 }),
            Call::script(),
        )
        .err()
        .ok_or("reader.toggleForTest must be refused when reader_missing is true")?;
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.message, cmds::NO_READER_MESSAGE);
    assert_eq!(test.web.applied.len(), before);
    Ok(())
}
