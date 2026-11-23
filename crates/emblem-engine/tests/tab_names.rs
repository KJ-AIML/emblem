//! P3e Stream B through `Engine::execute`, with the real registry and the fakes of
//! `emblem-testkit`: `tab.copyMarkdownLink` (the pure `markdown_link` and the command), `tab.rename`
//! (the clean rules, refusals, R4 for a private tab and for a script on a real world) and
//! `field.suggest {tabs: true}` (Search Tabs: only open tabs, `find_open`'s order, R4).

use std::error::Error;
use std::sync::Arc;

use emblem_blueprint::{Flags, Settings};
use emblem_domain::{BrowserState, Tab};
use emblem_engine::{Call, Effect, Engine, EngineError, Outcome, Registry, WebEvent, cmds};
use emblem_primitives::{ErrorCode, SiteUrl, TabId};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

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

    fn with_state(state: BrowserState) -> Res<W> {
        let clock = Arc::new(FakeClock::new(1_000));
        Ok(W {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock.clone()),
            web: FakeWeb::new(),
            host: FakeHost::new(),
            clock,
        })
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        match self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host)?
        {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::ui())
    }

    fn script(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::script())
    }

    /// A new tab from the window (selected), a millisecond after the last one, so `last_used`
    /// orders them.
    fn open(&mut self, params: Value) -> Res<TabId> {
        self.clock.advance(1);
        let out = self.ui("tab.new", params)?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    fn titled(&mut self, tab: TabId, title: &str) -> Res<()> {
        self.engine.on_web_event(
            WebEvent::Title {
                tab,
                title: title.to_owned(),
            },
            &mut self.web,
            &mut self.host,
        )?;
        Ok(())
    }

    fn select(&mut self, tab: TabId) -> Res<()> {
        self.clock.advance(1);
        self.ui("tab.select", json!({ "id": tab.0 }))?;
        Ok(())
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    fn tab(&self, id: TabId) -> Res<&Tab> {
        self.state()
            .strip
            .get(id)
            .ok_or_else(|| format!("no tab {}", id.0).into())
    }

    fn copied(&self) -> Option<String> {
        match self.web.applied.last() {
            Some(Effect::CopyText { text }) => Some(text.as_str().to_owned()),
            _ => None,
        }
    }

    fn copies(&self) -> usize {
        self.web
            .applied
            .iter()
            .filter(|e| matches!(e, Effect::CopyText { .. }))
            .count()
    }

    /// The ids `field.suggest` answered, in order; an error when a line is not an open tab.
    fn tab_lines(&mut self, text: &str, call: Call) -> Res<Vec<(u64, String)>> {
        let out = self.exec("field.suggest", json!({ "text": text, "tabs": true }), call)?;
        let mut got = Vec::new();
        for line in out.as_array().ok_or("not a list")? {
            if line["type"] != "openTab" {
                return Err(format!("not an open tab: {line}").into());
            }
            let id = line["id"].as_u64().ok_or("no id")?;
            let title = line["title"].as_str().ok_or("no title")?.to_owned();
            got.push((id, title));
        }
        Ok(got)
    }
}

fn code<T: std::fmt::Debug>(r: Result<T, EngineError>) -> Res<ErrorCode> {
    match r {
        Ok(v) => Err(format!("expected an error, got {v:?}").into()),
        Err(e) => Ok(e.code),
    }
}

fn url(s: &str) -> Res<SiteUrl> {
    Ok(SiteUrl::parse(s)?)
}

// ---- markdown_link -------------------------------------------------------------------------------

#[test]
fn markdown_link_escapes_the_backslash_first_then_the_brackets() -> Res<()> {
    let link = cmds::markdown_link(r"a [b] \c", &url("https://x.example/")?);
    assert_eq!(link, r"[a \[b\] \\c](https://x.example/)");
    // A line break in a title would end the link's line: it becomes a space.
    assert_eq!(
        cmds::markdown_link("one\ntwo", &url("https://x.example/")?),
        "[one two](https://x.example/)"
    );
    Ok(())
}

/// P3e review F5: the label is usually the page's title, which the page writes. A `<` would open
/// raw HTML or an autolink and a backtick a code span (which binds tighter than the link's
/// brackets), so both, and `>`, are escaped too. `*` and `_` stay: emphasis cannot cross a link's
/// brackets (CommonMark parses the link first), so they cannot end it.
#[test]
fn markdown_link_escapes_angle_brackets_and_the_backtick() -> Res<()> {
    let x = url("https://real.example/")?;
    assert_eq!(
        cmds::markdown_link(r#"<a href="https://evil.example">Docs</a>"#, &x),
        r#"[\<a href="https://evil.example"\>Docs\</a\>](https://real.example/)"#
    );
    assert_eq!(
        cmds::markdown_link("a`b", &url("https://x.example/?q=`")?),
        "[a\\`b](https://x.example/?q=`)"
    );
    assert_eq!(
        cmds::markdown_link("*bold* _it_", &x),
        "[*bold* _it_](https://real.example/)"
    );
    Ok(())
}

/// P3e review F3: a title with a right-to-left override would turn `](https://…)` around where the
/// link is pasted as text, so the label keeps no bidi control, direction mark, zero-width
/// character or line separator (`tabs::is_hidden_mark`, the rule of `clean_tab_name`).
#[test]
fn markdown_link_drops_bidi_controls_and_zero_width_characters_from_the_label() -> Res<()> {
    let x = url("https://real.example/")?;
    assert_eq!(
        cmds::markdown_link("Docs\u{202E}gpj.exe\u{2066}", &x),
        "[Docsgpj.exe](https://real.example/)"
    );
    assert_eq!(
        cmds::markdown_link(
            "a\u{200B}b\u{200D}c\u{FEFF}d\u{2028}e\u{200F}f\u{061C}g",
            &x
        ),
        "[abcdefg](https://real.example/)"
    );
    Ok(())
}

#[test]
fn markdown_link_encodes_parentheses_and_spaces_and_drops_credentials() -> Res<()> {
    let link = cmds::markdown_link("Wiki", &url("https://x.example/a_(b)/c d#e f")?);
    assert_eq!(link, "[Wiki](https://x.example/a_%28b%29/c%20d#e%20f)");
    // An opaque path keeps a space as it is (the URL parser encodes it only in a hierarchical
    // path, a query and a fragment), so this one is the link's own encoding (review test gap).
    let opaque = url("about:a b")?;
    assert!(opaque.display_without_credentials().contains("a b"));
    assert_eq!(cmds::markdown_link("Note", &opaque), "[Note](about:a%20b)");
    let link = cmds::markdown_link("Mine", &url("https://u:p@x.example/")?);
    assert_eq!(link, "[Mine](https://x.example/)");
    assert!(!link.contains("u:p"));
    Ok(())
}

// ---- tab.copyMarkdownLink ------------------------------------------------------------------------

#[test]
fn copy_markdown_link_copies_the_label_and_the_address_once() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://a.example/p" }))?;
    w.titled(a, "A [page]")?;
    let before = w.copies();
    w.ui("tab.copyMarkdownLink", json!({}))?;
    assert_eq!(w.copies(), before + 1, "one CopyText");
    assert_eq!(
        w.copied().as_deref(),
        Some(r"[A \[page\]](https://a.example/p)")
    );
    // A renamed tab is linked by its name.
    w.ui("tab.rename", json!({ "name": "Mine" }))?;
    w.ui("tab.copyMarkdownLink", json!({ "id": a.0 }))?;
    assert_eq!(w.copied().as_deref(), Some("[Mine](https://a.example/p)"));
    // A script has no clipboard.
    assert_eq!(
        code(w.script("tab.copyMarkdownLink", json!({})))?,
        ErrorCode::SurfaceDenied
    );
    Ok(())
}

#[test]
fn copy_markdown_link_refuses_a_blank_tab_an_internal_page_and_a_reader() -> Res<()> {
    let mut w = W::new()?;
    w.open(json!({}))?;
    assert_eq!(
        code(w.ui("tab.copyMarkdownLink", json!({})))?,
        ErrorCode::Unavailable,
        "blank"
    );
    w.ui("page.open", json!({ "page": "settings" }))?;
    assert_eq!(
        code(w.ui("tab.copyMarkdownLink", json!({})))?,
        ErrorCode::Unavailable,
        "internal"
    );
    assert_eq!(
        code(w.ui("tab.copyMarkdownLink", json!({ "id": 99 })))?,
        ErrorCode::NotFound
    );
    // A reading view (its address is `emblem://reader?tab=N`).
    let mut state = BrowserState::default();
    let mut reader = Tab::new(TabId(5), emblem_primitives::Millis(0));
    reader.url = Some(url("emblem://reader?tab=4")?);
    reader.title = "Reader".to_owned();
    state.strip.tabs.push(reader);
    state.strip.selected = Some(TabId(5));
    let mut r = W::with_state(state)?;
    assert_eq!(
        code(r.ui("tab.copyMarkdownLink", json!({})))?,
        ErrorCode::Unavailable,
        "reader"
    );
    assert_eq!(
        code(r.ui("tab.rename", json!({ "name": "x" })))?,
        ErrorCode::Unavailable,
        "a reader keeps its name"
    );
    assert_eq!(w.copies() + r.copies(), 0, "nothing reached the clipboard");
    Ok(())
}

// ---- tab.rename ----------------------------------------------------------------------------------

#[test]
fn rename_cleans_the_name_and_an_empty_one_gives_the_title_back() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    w.titled(a, "Title")?;
    // 101 characters: 100 are kept.
    w.ui("tab.rename", json!({ "name": "n".repeat(101) }))?;
    assert_eq!(w.tab(a)?.name.as_deref().map(str::len), Some(100));
    // Control characters go, the rest is trimmed.
    w.ui("tab.rename", json!({ "id": a.0, "name": "  Wo\u{7}rk\n " }))?;
    assert_eq!(w.tab(a)?.name.as_deref(), Some("Work"));
    assert_eq!(w.tab(a)?.label(), "Work");
    // Spaces only: the title is back.
    w.ui("tab.rename", json!({ "name": "   " }))?;
    assert_eq!(w.tab(a)?.name, None);
    assert_eq!(w.tab(a)?.label(), "Title");
    Ok(())
}

/// A rename is refused where Copy Address is, in its words (`web_address`, P3e review F9): the
/// window says the same when Rename Tab… begins on such a tab. A blank tab has no page yet.
#[test]
fn rename_refuses_an_internal_page_a_blank_tab_and_a_missing_tab() -> Res<()> {
    let mut w = W::new()?;
    w.ui("page.open", json!({ "page": "settings" }))?;
    let err = w.ui("tab.rename", json!({ "name": "Prefs" }));
    let Err(e) = err else {
        return Err("an internal page was renamed".into());
    };
    assert_eq!(e.code, ErrorCode::Unavailable);
    assert_eq!(e.message, "rename: this is not a web page");
    let blank = w.open(json!({}))?;
    let Err(e) = w.ui("tab.rename", json!({ "id": blank.0, "name": "Later" })) else {
        return Err("a blank tab was renamed".into());
    };
    assert_eq!(e.code, ErrorCode::Unavailable);
    assert_eq!(e.message, "rename: this tab has no page yet");
    assert_eq!(w.tab(blank)?.name, None);
    assert_eq!(
        code(w.ui("tab.rename", json!({ "id": 99, "name": "x" })))?,
        ErrorCode::NotFound
    );
    Ok(())
}

#[test]
fn a_private_tabs_name_never_reaches_the_store() -> Res<()> {
    let mut w = W::new()?;
    w.open(json!({ "url": "https://public.example/" }))?;
    let p = w.open(json!({ "url": "https://secret.example/", "private": true }))?;
    let written = w.host.persisted.len();
    w.ui("tab.rename", json!({ "id": p.0, "name": "Hidden Name" }))?;
    assert_eq!(w.tab(p)?.name.as_deref(), Some("Hidden Name"));
    // Nothing new was written, and nothing written anywhere holds the name.
    assert_eq!(w.host.persisted.len(), written);
    let everything = format!("{:?}", w.host.persisted);
    assert!(!everything.contains("Hidden Name"), "{everything}");
    // A normal tab's name is written (the session).
    let a = w.state().strip.tabs[0].id;
    w.ui("tab.rename", json!({ "id": a.0, "name": "Kept Name" }))?;
    let everything = format!("{:?}", w.host.persisted);
    assert!(everything.contains("Kept Name"));
    assert!(!everything.contains("Hidden Name"));
    Ok(())
}

#[test]
fn a_script_on_a_real_world_cannot_rename_a_private_tab_and_a_test_world_may() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://a.example/" }))?;
    let p = w.open(json!({ "url": "https://secret.example/", "private": true }))?;
    assert_eq!(
        code(w.script("tab.rename", json!({ "id": p.0, "name": "x" })))?,
        ErrorCode::NotFound
    );
    // Selected, it is not there for the script either.
    assert_eq!(
        code(w.script("tab.rename", json!({ "name": "x" })))?,
        ErrorCode::NotFound
    );
    assert_eq!(w.tab(p)?.name, None);
    // A normal tab it may.
    w.script("tab.rename", json!({ "id": a.0, "name": "Bench" }))?;
    assert_eq!(w.tab(a)?.name.as_deref(), Some("Bench"));
    let mut t = W::test_world()?;
    let p = t.open(json!({ "url": "https://secret.example/", "private": true }))?;
    t.script("tab.rename", json!({ "id": p.0, "name": "Seen" }))?;
    assert_eq!(t.tab(p)?.name.as_deref(), Some("Seen"));
    Ok(())
}

// ---- field.suggest {tabs: true} -----------------------------------------------------------------

#[test]
fn search_tabs_answers_only_open_tabs_newest_first() -> Res<()> {
    let mut w = W::new()?;
    // A page in the history that would be offered by the address mode.
    let a = w.open(json!({ "url": "https://alpha.example/" }))?;
    w.titled(a, "Alpha")?;
    let b = w.open(json!({ "url": "https://beta.example/" }))?;
    w.titled(b, "Beta")?;
    let c = w.open(json!({ "url": "https://gamma.example/" }))?;
    w.titled(c, "Gamma")?;
    let blank = w.open(json!({}))?;
    w.select(a)?;
    w.select(c)?;
    // `c` is selected; `a` was used after `b`; the blank tab is left out.
    let all = w.tab_lines("", Call::ui())?;
    assert_eq!(
        all,
        [(a.0, "Alpha".to_owned()), (b.0, "Beta".to_owned())],
        "not {blank:?}"
    );
    // Typing: only what holds it; no history row, no search row.
    assert_eq!(w.tab_lines("BET", Call::ui())?, [(b.0, "Beta".to_owned())]);
    assert_eq!(w.tab_lines("example", Call::ui())?.len(), 2);
    assert!(w.tab_lines("nothing like it", Call::ui())?.is_empty());
    // A renamed tab is found by its name and shown by it.
    w.ui("tab.rename", json!({ "id": b.0, "name": "Work" }))?;
    assert_eq!(w.tab_lines("work", Call::ui())?, [(b.0, "Work".to_owned())]);
    // `tabs: false` is today's: history rows and the search row.
    let out = w.ui("field.suggest", json!({ "text": "alpha" }))?;
    let kinds: Vec<&str> = out
        .as_array()
        .ok_or("not a list")?
        .iter()
        .filter_map(|l| l["type"].as_str())
        .collect();
    assert!(kinds.contains(&"search"), "{kinds:?}");
    assert!(kinds.contains(&"openTab"), "{kinds:?}");
    Ok(())
}

#[test]
fn search_tabs_shows_at_most_eight_rows() -> Res<()> {
    let mut w = W::new()?;
    for n in 0..12 {
        w.open(json!({ "url": format!("https://s{n}.example/") }))?;
    }
    assert_eq!(w.tab_lines("", Call::ui())?.len(), 8);
    assert_eq!(w.tab_lines("example", Call::ui())?.len(), 8);
    Ok(())
}

#[test]
fn search_tabs_offers_a_script_on_a_real_world_no_private_tab() -> Res<()> {
    let mut w = W::new()?;
    let a = w.open(json!({ "url": "https://open.example/" }))?;
    let p = w.open(json!({ "url": "https://secret.example/", "private": true }))?;
    let b = w.open(json!({ "url": "https://other.example/" }))?;
    let ids = |lines: Vec<(u64, String)>| lines.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
    // The window sees it.
    assert_eq!(ids(w.tab_lines("", Call::ui())?), [p.0, a.0]);
    // A script on a real world does not, even typing its host.
    assert_eq!(ids(w.tab_lines("", Call::script())?), [a.0]);
    assert!(w.tab_lines("secret", Call::script())?.is_empty());
    // With the private tab selected, the script's strip has no selection: the others are offered.
    w.select(p)?;
    assert_eq!(ids(w.tab_lines("", Call::script())?), [b.0, a.0]);
    // A test world's script sees it.
    let mut t = W::test_world()?;
    t.open(json!({ "url": "https://open.example/" }))?;
    let tp = t.open(json!({ "url": "https://secret.example/", "private": true }))?;
    t.open(json!({}))?;
    assert_eq!(ids(t.tab_lines("secret", Call::script())?), [tp.0]);
    Ok(())
}

#[test]
fn search_tabs_offers_only_this_spaces_tabs() -> Res<()> {
    let mut w = W::with_state(BrowserState {
        settings: Settings {
            flags: Flags {
                spaces: true,
                ..Flags::default()
            },
            ..Settings::default()
        },
        ..BrowserState::default()
    })?;
    let here = w.open(json!({ "url": "https://home.example/" }))?;
    w.open(json!({ "url": "https://home-too.example/" }))?;
    w.ui("space.new", json!({}))?;
    w.open(json!({ "url": "https://away.example/" }))?;
    w.open(json!({ "url": "https://away-too.example/" }))?;
    let lines = w.tab_lines("", Call::ui())?;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines.iter().all(|(_, t)| t.starts_with("away")),
        "{lines:?}"
    );
    assert!(!lines.iter().any(|(id, _)| *id == here.0));
    assert!(w.tab_lines("home", Call::ui())?.is_empty(), "a parked tab");
    Ok(())
}
