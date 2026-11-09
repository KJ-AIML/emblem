//! The ports: traits the engine calls and an outer crate implements. `WebEngine` is the page
//! side (`emblem-web-wk` on macOS, `FakeWeb` in the testkit); `Host` is the app side (the
//! profile writer, the script socket). `WebEvent` is what the web engine sends back.
//!
//! Traits only: nothing here does I/O.

use emblem_domain::{DialogKind, ExternalUrl, FindStatus, IconKey, IconLink, Png};
use emblem_primitives::{DialogId, DownloadId, ErrorCode, ReplyId, SiteUrl, SurfaceId, TabId};
use emblem_store::{Persisted, Record};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::effects::Effect;
use crate::error::EngineError;

/// What the web engine on this machine can do. A command whose `available` needs one checks the
/// flag; the app fills it in at start. All `false` by default, so an engine that says nothing
/// promises nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    /// Content-blocker rule lists (Shield).
    pub content_rules: bool,
    /// User scripts that run at document start.
    pub user_scripts_at_start: bool,
    /// A separate script world, so a page cannot see what the engine runs.
    pub isolated_world: bool,
    /// The page's own back-forward and scroll state can be saved and restored.
    pub session_state: bool,
    /// The content process can be killed on request (`tab.crashForTest`).
    pub kill_for_test: bool,
    /// A page can be given a user style sheet for its host (the Curtain's way of hiding: WebKit's
    /// SPI, `curtain.pick`). Without it nothing can be hidden.
    pub host_style_sheets: bool,
}

/// Why an element pick ended without a choice (`WebEvent::PickEnded`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PickEnd {
    /// The person pressed Esc.
    Cancelled,
    /// The person clicked an element that has no selector Emblem can use that matches that element
    /// and nothing else (the picker never answers with a broad one).
    NoSelector,
    /// The picker could not start in the page, or its answer was not one the web engine could
    /// take (too long, not the right shape).
    Failed,
}

/// The web engine refused or failed an effect. Its code is always `ErrorCode::WebEngine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebError {
    /// For developers and logs.
    pub message: String,
    /// An `AdoptView` of a pending view whose own page closed it (`window.close()`) before the
    /// engine adopted it. Not a failure: the engine closes the tab it opened for it instead of
    /// giving that tab a fresh view.
    pub closed_by_page: bool,
}

impl WebError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            closed_by_page: false,
        }
    }

    /// The refusal of an `AdoptView` whose pending view its page closed (see `closed_by_page`).
    pub fn closed_by_page(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            closed_by_page: true,
        }
    }

    pub fn code(&self) -> ErrorCode {
        ErrorCode::WebEngine
    }
}

impl std::fmt::Display for WebError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "web engine: {}", self.message)
    }
}

impl std::error::Error for WebError {}

/// The page side of the browser.
pub trait WebEngine {
    fn capabilities(&self) -> Capabilities;

    /// Runs one effect. `CreateView`, `RestoreView` and `AdoptView` answer with the surface of
    /// the view they made (or adopted) (the engine puts it in the tab with `Event::TabLife`); every other effect answers
    /// `None`. An effect the engine cannot run is a `WebError`, never a panic.
    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError>;
}

/// The time a command may spend on work that the page, not the person, decides the size of: reading
/// mode's extraction of a hostile page. The layers below the app read no clock, so the app supplies
/// one backed by a monotonic `Instant`: `start(limit_ms)` gives a `Budget` that is spent `limit_ms`
/// after it was made. An engine with none (`Engine::with_stopwatch` not called) gives such work no
/// time limit, only its size caps.
pub trait Stopwatch: std::fmt::Debug + Send + Sync {
    fn start(&self, limit_ms: u64) -> Box<dyn emblem_domain::reader::Budget>;
}

/// The app side of the browser.
pub trait Host {
    /// Hands a record to the profile writer. `Persisted` can only be built from an event that
    /// may reach the disk (R4), so nothing private gets here.
    fn persist(&mut self, p: Persisted<Record>);

    /// Resolves a `Pending` reply: the script socket answers its caller, a wait ends.
    fn reply(&mut self, id: ReplyId, v: Result<serde_json::Value, EngineError>);
}

/// Something that happened outside the engine, sent to it by the web engine (and, for
/// `TimerFired`, by the app). The engine routes each one to the internal command `tab.webEvent`,
/// so it is also that command's params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum WebEvent {
    /// The tab committed a page at `url`.
    Committed { tab: TabId, url: SiteUrl },
    /// The page's title changed.
    Title { tab: TabId, title: String },
    /// The page finished loading.
    LoadFinished { tab: TabId },
    /// The content process of the tab died.
    ContentCrashed { tab: TabId },
    /// The answer to an `Effect::Eval`: the result as text, or the page's error text.
    EvalResult {
        reply: ReplyId,
        value: Result<String, String>,
    },
    /// The answer to an `Effect::Screenshot`.
    ScreenshotDone { reply: ReplyId, ok: bool },
    /// The answer to an `Effect::Find`: the page's `FindStatus`, or the page's error text (the
    /// text never has the query in it). R4: nothing of a search is in any other event.
    FindResult {
        reply: ReplyId,
        value: Result<FindStatus, String>,
    },
    /// The delay of an `Effect::Timer` has passed. The app delivers it; it is not a page event,
    /// but it comes the same way so the engine has one entry point for what happens outside.
    TimerFired { reply: ReplyId },
    /// The tab's page `page` (the URL of the document the script read, `document.URL`) finished
    /// loading and declares these icons (`<link rel="…icon…">`, read by a script in the isolated
    /// world; at most `icons::MAX_LINKS`). Not sent for a private tab. A report whose `page` is
    /// not on the site the tab is on now is a late one, and is dropped.
    IconLinks {
        tab: TabId,
        page: SiteUrl,
        links: Vec<IconLink>,
    },
    /// The answer to an `Effect::FetchIcon`, from the app's network bridge: the icon as a PNG
    /// (`icons::accept`), or `None` when the fetch was refused or failed or what came was not an
    /// icon.
    IconFetched { key: IconKey, png: Option<Png> },
    /// A page of `opener` opened a window (inv #9):
    /// - `surface: Some`: `target=_blank` or `window.open`. WebKit needs the new view at once, so
    ///   the web engine made it (with the opener's configuration, so its data store) and holds it
    ///   *pending*, in no tab, until the engine adopts it (`Effect::AdoptView`) or rejects it
    ///   (`Effect::RejectView`). Every one is answered exactly once.
    /// - `surface: None`: a ⌘-click or a middle click on a link (the navigation was cancelled):
    ///   the engine makes the tab and its view itself (`CreateView`). `background` is true unless
    ///   ⇧ was held too.
    ///
    /// `url`: what it loads (`None`: a blank page, or a scheme a tab cannot have). `gesture`: the
    /// person clicked or pressed a key on the opener within `popups::GESTURE_WINDOW_MS` (the
    /// web engine's ledger); always true for a ⌘-click.
    Opened {
        opener: TabId,
        surface: Option<SurfaceId>,
        url: Option<SiteUrl>,
        gesture: bool,
        #[serde(default)]
        background: bool,
    },
    /// The page of `tab` closed its own window (`window.close()`; WebKit allows it only for a
    /// window a script opened). The engine closes the tab only if a page opened it
    /// (`Tab::opener`); a tab the person opened stays.
    CloseRequested { tab: TabId },
    /// A page of `tab` went to a link for another app (`mailto:`, `tel:`, `zoommtg:`): the web
    /// engine cancelled the navigation. `gesture` as for `Opened`.
    ExternalScheme {
        tab: TabId,
        url: ExternalUrl,
        gesture: bool,
    },
    /// A page of `tab` asks something (`alert`, `confirm`, `prompt`), or a site it loads asks for
    /// a sign-in or has a certificate the system does not trust. The web engine returned from
    /// WebKit's delegate at once and keeps the completion handler under `id` (an id it made, below
    /// `DialogId::ENGINE_FIRST`) until `Effect::AnswerDialog`; it answers with a cancel itself
    /// when the tab closes, crashes or navigates, or the view goes. `origin` is the site that
    /// asks. Never `DialogKind::External` (that is the engine's own).
    Dialog {
        tab: TabId,
        id: DialogId,
        kind: DialogKind,
        origin: SiteUrl,
    },
    /// A page of `tab` started the download `id` (a response the page cannot show, an
    /// `attachment`, an `<a download>`, or `Effect::StartDownload`). The web engine picked its
    /// file at once (`downloads::destination`: never one that exists, never outside the downloads
    /// folder): `name` is the file's name, `path` where it goes. `url` is where it comes from
    /// (`None` for an address that is not a `SiteUrl`, a `blob:`). Its ids are the web engine's,
    /// from the first one the app gave it. Not for a pending view's page (`tab` 0 then).
    DownloadStarted {
        tab: TabId,
        id: DownloadId,
        url: Option<SiteUrl>,
        name: String,
        path: String,
    },
    /// Bytes received by the download `id` (`total`: the size, when known). Only while
    /// `Effect::WatchDownloads {on: true}` holds, and only when they changed.
    DownloadProgress {
        id: DownloadId,
        done: u64,
        total: Option<u64>,
    },
    /// The download `id` is complete on disk.
    DownloadFinished { id: DownloadId },
    /// The download `id` stopped on an error (also: a file that appeared at its path before it
    /// was written, which is never overwritten), or a pause that left no resume data.
    /// `resumable`: the web engine kept resume data (memory only), so `download.resume` can go on.
    DownloadFailed { id: DownloadId, resumable: bool },
    /// The person clicked an element while the picker of the pick `token` ran in `tab`'s page
    /// (`Effect::StartPick`): the selector that names it (the page checked it names that element
    /// alone) and a label, both text from the page. The web engine has length-checked both before
    /// copying them; the engine checks the selector against the grammar again
    /// (`curtain::validate_selector`) and the pick against the page it began on. The picker is
    /// gone from the page by then.
    Picked {
        tab: TabId,
        token: ReplyId,
        selector: String,
        label: String,
    },
    /// The pick `token` ended in `tab`'s page with no choice (`PickEnd`). The picker is gone from
    /// the page by then.
    PickEnded {
        tab: TabId,
        token: ReplyId,
        why: PickEnd,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{BrowserState, Event};
    use serde_json::json;

    fn url() -> SiteUrl {
        SiteUrl::parse("https://example.com/a").unwrap()
    }

    fn every_event() -> Vec<WebEvent> {
        vec![
            WebEvent::Committed {
                tab: TabId(1),
                url: url(),
            },
            WebEvent::Title {
                tab: TabId(1),
                title: "Example".to_owned(),
            },
            WebEvent::LoadFinished { tab: TabId(1) },
            WebEvent::ContentCrashed { tab: TabId(2) },
            WebEvent::EvalResult {
                reply: ReplyId(3),
                value: Ok("hello".to_owned()),
            },
            WebEvent::EvalResult {
                reply: ReplyId(4),
                value: Err("ReferenceError".to_owned()),
            },
            WebEvent::ScreenshotDone {
                reply: ReplyId(5),
                ok: true,
            },
            WebEvent::TimerFired { reply: ReplyId(6) },
            WebEvent::FindResult {
                reply: ReplyId(7),
                value: Ok(FindStatus {
                    index: 3,
                    total: 17,
                    capped: false,
                }),
            },
            WebEvent::FindResult {
                reply: ReplyId(8),
                value: Err("TypeError".to_owned()),
            },
            WebEvent::IconLinks {
                tab: TabId(1),
                page: url(),
                links: vec![IconLink::new(url(), "icon")],
            },
            WebEvent::IconFetched {
                key: IconKey::of(&url()).unwrap(),
                png: None,
            },
            WebEvent::Opened {
                opener: TabId(1),
                surface: Some(SurfaceId(7)),
                url: Some(url()),
                gesture: true,
                background: false,
            },
            WebEvent::Opened {
                opener: TabId(1),
                surface: None,
                url: None,
                gesture: false,
                background: true,
            },
            WebEvent::ExternalScheme {
                tab: TabId(1),
                url: ExternalUrl::parse("mailto:a@b.c").unwrap(),
                gesture: true,
            },
            WebEvent::CloseRequested { tab: TabId(3) },
            WebEvent::Dialog {
                tab: TabId(1),
                id: DialogId(4),
                kind: DialogKind::Prompt {
                    message: "name?".to_owned(),
                    default: "abc".to_owned(),
                },
                origin: url(),
            },
            WebEvent::DownloadStarted {
                tab: TabId(1),
                id: DownloadId(3),
                url: Some(url()),
                name: "a.bin".to_owned(),
                path: "/d/a.bin".to_owned(),
            },
            WebEvent::DownloadProgress {
                id: DownloadId(3),
                done: 5,
                total: None,
            },
            WebEvent::DownloadFinished { id: DownloadId(3) },
            WebEvent::DownloadFailed {
                id: DownloadId(3),
                resumable: true,
            },
            WebEvent::Picked {
                tab: TabId(1),
                token: ReplyId(9),
                selector: "#ad".to_owned(),
                label: "div Ad".to_owned(),
            },
            WebEvent::PickEnded {
                tab: TabId(1),
                token: ReplyId(9),
                why: PickEnd::NoSelector,
            },
        ]
    }

    #[test]
    fn web_events_round_trip_through_json() {
        for e in every_event() {
            let json = serde_json::to_value(&e).unwrap();
            let back: WebEvent = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(back, e, "{json}");
        }
    }

    #[test]
    fn web_events_have_a_tagged_camel_case_wire_form() {
        let e = WebEvent::Committed {
            tab: TabId(1),
            url: url(),
        };
        assert_eq!(
            serde_json::to_value(e).unwrap(),
            json!({ "type": "committed", "tab": 1, "url": "https://example.com/a" })
        );
        let crashed: WebEvent =
            serde_json::from_value(json!({ "type": "contentCrashed", "tab": 9 })).unwrap();
        assert_eq!(crashed, WebEvent::ContentCrashed { tab: TabId(9) });
        assert_eq!(
            serde_json::to_value(WebEvent::TimerFired { reply: ReplyId(8) }).unwrap(),
            json!({ "type": "timerFired", "reply": 8 })
        );
        assert_eq!(
            serde_json::to_value(WebEvent::FindResult {
                reply: ReplyId(9),
                value: Ok(FindStatus {
                    index: 1,
                    total: 2,
                    capped: true
                })
            })
            .unwrap(),
            json!({ "type": "findResult", "reply": 9,
                    "value": { "Ok": { "index": 1, "total": 2, "capped": true } } })
        );
        let eval: WebEvent = serde_json::from_value(
            json!({ "type": "evalResult", "reply": 2, "value": { "Ok": "x" } }),
        )
        .unwrap();
        assert_eq!(
            eval,
            WebEvent::EvalResult {
                reply: ReplyId(2),
                value: Ok("x".to_owned())
            }
        );
    }

    #[test]
    fn web_events_refuse_what_they_do_not_know() {
        for bad in [
            json!({ "type": "nope", "tab": 1 }),
            json!({ "type": "loadFinished", "tab": 1, "extra": true }),
            json!({ "type": "loadFinished" }),
            json!({ "type": "timerFired" }),
            json!({ "type": "timerFired", "reply": 1, "after": 5 }),
            // An answer to a search that is not three sound numbers is not a result.
            json!({ "type": "findResult", "reply": 1, "value": { "Ok": { "index": 1 } } }),
            json!({ "tab": 1 }),
            // A scheme off the allow-list is not a SiteUrl, so it is not a Committed.
            json!({ "type": "committed", "tab": 1, "url": "javascript:alert(1)" }),
        ] {
            assert!(
                serde_json::from_value::<WebEvent>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn icon_events_have_a_tagged_camel_case_wire_form() {
        let e = WebEvent::IconFetched {
            key: IconKey::of(&url()).unwrap(),
            png: None,
        };
        assert_eq!(
            serde_json::to_value(e).unwrap(),
            json!({ "type": "iconFetched", "key": "https://example.com:443", "png": null })
        );
        let links: WebEvent = serde_json::from_value(json!({
            "type": "iconLinks", "tab": 2, "page": "https://example.com/a",
            "links": [{ "href": "https://example.com/i.png", "rel": "icon" }]
        }))
        .unwrap();
        assert_eq!(
            links,
            WebEvent::IconLinks {
                tab: TabId(2),
                page: url(),
                links: vec![IconLink::new(
                    SiteUrl::parse("https://example.com/i.png").unwrap(),
                    "icon"
                )],
            }
        );
        // A key without its port, or bytes that are not a PNG, are not an `IconFetched`.
        for bad in [
            json!({ "type": "iconFetched", "key": "https://example.com", "png": null }),
            json!({ "type": "iconFetched", "key": "https://example.com:443", "png": "R0lGODlh" }),
        ] {
            assert!(
                serde_json::from_value::<WebEvent>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn pick_events_have_a_tagged_camel_case_wire_form() {
        let e = WebEvent::PickEnded {
            tab: TabId(2),
            token: ReplyId(5),
            why: PickEnd::Cancelled,
        };
        assert_eq!(
            serde_json::to_value(e).unwrap(),
            json!({ "type": "pickEnded", "tab": 2, "token": 5, "why": "cancelled" })
        );
        let picked: WebEvent = serde_json::from_value(json!({
            "type": "picked", "tab": 2, "token": 5, "selector": "#a", "label": "div A"
        }))
        .unwrap();
        assert_eq!(
            picked,
            WebEvent::Picked {
                tab: TabId(2),
                token: ReplyId(5),
                selector: "#a".to_owned(),
                label: "div A".to_owned()
            }
        );
        for bad in [
            json!({ "type": "picked", "tab": 2, "token": 5, "selector": "#a" }),
            json!({ "type": "pickEnded", "tab": 2, "token": 5, "why": "bored" }),
            json!({ "type": "pickEnded", "tab": 2, "token": 5, "why": "cancelled", "x": 1 }),
        ] {
            assert!(
                serde_json::from_value::<WebEvent>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn web_event_has_a_json_schema() {
        let schema = serde_json::to_value(schemars::schema_for!(WebEvent)).unwrap();
        assert!(schema.to_string().contains("contentCrashed"), "{schema}");
    }

    #[test]
    fn capabilities_default_to_nothing() {
        let c = Capabilities::default();
        assert!(
            !c.content_rules
                && !c.user_scripts_at_start
                && !c.isolated_world
                && !c.session_state
                && !c.kill_for_test
                && !c.host_style_sheets
        );
    }

    #[test]
    fn a_web_error_is_a_web_engine_error_with_its_message() {
        let e = WebError::new("no such view");
        assert_eq!(e.code(), ErrorCode::WebEngine);
        assert_eq!(e.to_string(), "web engine: no such view");
    }

    struct Web {
        applied: Vec<Effect>,
    }
    impl WebEngine for Web {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                content_rules: true,
                ..Capabilities::default()
            }
        }
        fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
            self.applied.push(e.clone());
            match e {
                Effect::CreateView { tab, .. } => Ok(Some(SurfaceId(tab.0))),
                Effect::KillContentForTest { .. } => Err(WebError::new("not supported")),
                _ => Ok(None),
            }
        }
    }

    #[derive(Default)]
    struct Hostess {
        persisted: Vec<Persisted<Record>>,
        replies: Vec<(ReplyId, Result<serde_json::Value, EngineError>)>,
    }
    impl Host for Hostess {
        fn persist(&mut self, p: Persisted<Record>) {
            self.persisted.push(p);
        }
        fn reply(&mut self, id: ReplyId, v: Result<serde_json::Value, EngineError>) {
            self.replies.push((id, v));
        }
    }

    #[test]
    fn the_ports_work_as_trait_objects() {
        let mut web = Web { applied: vec![] };
        let w: &mut dyn WebEngine = &mut web;
        assert!(w.capabilities().content_rules);
        let create = Effect::CreateView {
            tab: TabId(4),
            url: None,
            private: false,
            share_store_with: None,
        };
        assert_eq!(w.apply(&create), Ok(Some(SurfaceId(4))));
        assert_eq!(w.apply(&Effect::FocusField), Ok(None));
        assert_eq!(
            w.apply(&Effect::KillContentForTest { tab: TabId(4) }),
            Err(WebError::new("not supported"))
        );
        assert_eq!(web.applied.len(), 3);

        let mut host = Hostess::default();
        let h: &mut dyn Host = &mut host;
        // `Persisted` only comes from `from_event`, as the engine builds it.
        let state = BrowserState::default();
        let event = Event::SettingsChanged(state.settings.clone());
        let p = Persisted::from_event(&event, &state).unwrap();
        h.persist(p);
        h.reply(ReplyId(1), Ok(json!("done")));
        h.reply(
            ReplyId(2),
            Err(EngineError::new(ErrorCode::NotFound, "no tab")),
        );
        assert_eq!(host.persisted.len(), 1);
        assert_eq!(host.replies[0], (ReplyId(1), Ok(json!("done"))));
        assert_eq!(host.replies[1].0, ReplyId(2));
    }
}
