//! The suggestions under the address field: the root view of an `Overlay` (a child window, so
//! it covers the page). It shows what `field.suggest` answered; a click picks a line, which the
//! main window turns into a command (`WindowView::pick`).

use emblem_domain::site_completion;
use emblem_primitives::{SiteUrl, TabId};
use gpui::{
    Context, FontWeight, MouseButton, Pixels, SharedString, Window, WindowHandle, div, prelude::*,
    px,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ui::field_text::clip_display;
use crate::ui::theme::Theme;
use crate::ui::window::WindowView;

/// The most characters of what was typed that the inline "Search for" row shows: the row is one line
/// of at most a window's width, and what is typed can be a 2 MiB paste (P6 review theme M3: shaping
/// that whole text, in the pill's panel and in the new-tab page, every frame, stalls the window).
/// What the row RUNS (`Line::command`) is the whole text.
pub const SEARCH_ROW_CHARS: usize = 200;

/// One line of `field.suggest`'s answer (its wire form).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Line {
    /// A page from the history; `inline` when it is the site whose name the field fills in
    /// (`completion`).
    Url {
        url: String,
        title: String,
        inline: bool,
    },
    /// A page the person bookmarked.
    Bookmark { url: String, title: String },
    /// An open tab: switch to it.
    OpenTab { id: TabId, title: String },
    /// Search for this.
    Search { query: String },
    /// Not a line of `field.suggest`'s answer: a dim row that says there is nothing to pick
    /// (Search Tabs with no other open tab: `NO_OTHER_TABS`). It is never chosen and has no
    /// click (`Line::picks`).
    #[serde(skip)]
    Note { text: String },
}

/// The note Search Tabs shows when no other tab matches (or there is none).
pub const NO_OTHER_TABS: &str = "No other open tabs";

impl Line {
    /// The command that picking this line runs, with its params.
    pub fn command(&self) -> (&'static str, Value) {
        match self {
            Line::Url { url, .. } | Line::Bookmark { url, .. } => {
                ("field.submit", json!({ "text": url }))
            }
            Line::OpenTab { id, .. } => ("tab.select", json!({ "id": id.0 })),
            Line::Search { query } => ("field.submit", json!({ "text": query })),
            // Never run: a note is never chosen and has no click (`picks`). Should it be, the
            // keyboard goes back to the field, which is where it was.
            Line::Note { .. } => ("field.focus", json!({})),
        }
    }

    /// Can this line be chosen and clicked? Every line but a note.
    pub fn picks(&self) -> bool {
        !matches!(self, Line::Note { .. })
    }
}

impl Line {
    /// The words of the line: the strong part (a title, or the address when there is no title) and
    /// the weak one (the address, or the tab's title). The pill's panel and the new-tab page's list
    /// both draw these, so the wording is in one place. The "Search for" row shows at most
    /// `SEARCH_ROW_CHARS` characters of the query, with "…" when it is cut (only the start of the
    /// query is looked at, so a 2 MiB one costs what a short one does).
    pub fn texts(&self) -> (SharedString, SharedString) {
        match self {
            Line::Url { url, title, .. } | Line::Bookmark { url, title } if title.is_empty() => {
                (url.clone().into(), "".into())
            }
            Line::Url { url, title, .. } => (title.clone().into(), url.clone().into()),
            // A star before the title says the page is a bookmark.
            Line::Bookmark { url, title } => {
                (format!("\u{2605} {title}").into(), url.clone().into())
            }
            Line::OpenTab { title, .. } => ("Switch to tab".into(), title.clone().into()),
            Line::Note { text } => (text.clone().into(), "".into()),
            Line::Search { query } => (
                format!(
                    "Search for \u{201c}{}\u{201d}",
                    clip_display(query, SEARCH_ROW_CHARS)
                )
                .into(),
                "".into(),
            ),
        }
    }
}

/// `field.suggest`'s answer as lines; anything else is no lines.
pub fn lines_of(answer: Option<Value>) -> Vec<Line> {
    answer
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// What the field fills in after `typed` for `lines`, its suggestions: the rest of the name of the
/// site on the first line, which is then the chosen one, so Return goes there. Empty when the name
/// is typed in full; `None` when no site's name starts with `typed`.
pub fn completion(lines: &[Line], typed: &str) -> Option<String> {
    let Some(Line::Url {
        url, inline: true, ..
    }) = lines.first()
    else {
        return None;
    };
    site_completion(typed, &SiteUrl::parse(url).ok()?)
}

/// The height of one line, and the panel's padding.
pub const ROW: f32 = 30.;
pub const PAD: f32 = 4.;

/// The panel's height for `rows` lines.
pub fn panel_height(rows: usize) -> Pixels {
    let rows = u16::try_from(rows).unwrap_or(u16::MAX);
    px(f32::from(rows) * ROW + 2. * PAD)
}

/// The overlay's view.
pub struct Suggestions {
    pub lines: Vec<Line>,
    pub chosen: Option<usize>,
    /// The main window, which a click reports to.
    pub main: Option<WindowHandle<WindowView>>,
}

impl Suggestions {
    pub fn new() -> Suggestions {
        Suggestions {
            lines: Vec::new(),
            chosen: None,
            main: None,
        }
    }
}

impl Render for Suggestions {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let main = self.main;
        let rows = self.lines.iter().enumerate().map(|(i, line)| {
            let chosen = self.chosen == Some(i);
            let picks = line.picks();
            let (strong, weak) = line.texts();
            div()
                .id(("suggestion", i))
                .h(px(ROW))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(px(6.))
                .when(chosen && picks, |row| row.bg(theme.panel_chosen))
                .when(picks, |row| {
                    row.hover(|row| row.bg(theme.panel_chosen)).on_mouse_down(
                        MouseButton::Left,
                        move |_, _, cx| {
                            crate::platform::sys::trampoline::guard(|| {
                                if let Some(main) = main {
                                    let _gone = main
                                        .update(cx, |root, window, cx| root.pick(i, window, cx));
                                }
                            });
                        },
                    )
                })
                .child(
                    div()
                        .text_color(if picks { theme.ink } else { theme.ink_dim })
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(strong),
                )
                .child(
                    div()
                        .flex_1()
                        .text_color(theme.ink_dim)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(weak),
                )
        });
        div()
            .size_full()
            .p(px(PAD))
            .bg(theme.panel)
            .border_1()
            .border_color(theme.rule)
            .rounded(px(8.))
            .text_size(px(13.))
            .children(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::BrowserState;
    use emblem_engine::{
        Call, Capabilities, Effect, Engine, Host, Outcome, Registry, WebEngine, cmds,
    };
    use emblem_primitives::{Millis, SiteUrl, SurfaceId};
    use std::sync::Arc;

    /// The wording of a line, for the pill's panel and the new-tab page alike (the page used to
    /// carry a copy: a source check keeps it from coming back).
    #[test]
    fn a_line_says_what_it_is_in_one_place() {
        let text = |l: &Line| {
            let (strong, weak) = l.texts();
            (strong.to_string(), weak.to_string())
        };
        let url = |title: &str| Line::Url {
            url: "https://a.example/".to_owned(),
            title: title.to_owned(),
            inline: false,
        };
        assert_eq!(
            text(&url("A page")),
            ("A page".to_owned(), "https://a.example/".to_owned())
        );
        assert_eq!(
            text(&url("")),
            ("https://a.example/".to_owned(), String::new()),
            "no title: the address alone"
        );
        let bookmark = Line::Bookmark {
            url: "https://b.example/".to_owned(),
            title: "B".to_owned(),
        };
        assert_eq!(
            text(&bookmark),
            ("\u{2605} B".to_owned(), "https://b.example/".to_owned())
        );
        let tab = Line::OpenTab {
            id: TabId(4),
            title: "Mail".to_owned(),
        };
        assert_eq!(text(&tab), ("Switch to tab".to_owned(), "Mail".to_owned()));
        let search = Line::Search {
            query: "rust".to_owned(),
        };
        assert_eq!(
            text(&search),
            ("Search for \u{201c}rust\u{201d}".to_owned(), String::new())
        );
        let page = include_str!("pages/newtab.rs");
        let page = &page[..page.find("#[cfg(test)]").unwrap()];
        assert!(
            !page.contains("Switch to tab") && !page.contains("Search for"),
            "the new-tab page carries its own copy of the suggestion wording"
        );
    }

    /// P6 review theme M3: the "Search for" row of a 2 MiB paste shows its first 200 characters and
    /// an ellipsis, in time that does not depend on the paste's length, and the row still RUNS the
    /// whole text. (Mutation: `texts` without the clip: the row is 2 MiB long.)
    #[test]
    fn the_search_row_of_a_huge_paste_is_clipped_to_200_characters() {
        use std::time::Instant;
        let query = "q".repeat(2 << 20);
        let line = Line::Search {
            query: query.clone(),
        };
        let started = Instant::now();
        let mut longest = 0;
        for _ in 0..50 {
            let (strong, weak) = line.texts();
            longest = longest.max(strong.chars().count());
            assert!(weak.is_empty());
        }
        // `Search for “` and `”` around at most 200 characters and the ellipsis.
        let wrapper = "Search for \u{201c}\u{201d}".chars().count();
        assert_eq!(longest, wrapper + SEARCH_ROW_CHARS + 1);
        let (strong, _) = line.texts();
        assert!(strong.ends_with("q\u{2026}\u{201d}"), "{strong}");
        // Fifty rows of a 2 MiB query in well under a second (cut: microseconds each; whole: a copy
        // of 2 MiB and a format each, and the shaping later).
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        // What picking the row runs is the whole text.
        assert_eq!(line.command(), ("field.submit", json!({ "text": query })));
        // A short query is shown whole, and one of exactly 200 characters too.
        for n in [3, SEARCH_ROW_CHARS] {
            let short = Line::Search {
                query: "a".repeat(n),
            };
            assert_eq!(
                short.texts().0.to_string(),
                format!("Search for \u{201c}{}\u{201d}", "a".repeat(n))
            );
        }
    }

    struct NoWeb;
    impl WebEngine for NoWeb {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn apply(&mut self, _: &Effect) -> Result<Option<SurfaceId>, emblem_engine::WebError> {
            Ok(None)
        }
    }
    struct NoHost;
    impl Host for NoHost {
        fn persist(&mut self, _: emblem_store::Persisted<emblem_store::Record>) {}
        fn reply(
            &mut self,
            _: emblem_primitives::ReplyId,
            _: Result<Value, emblem_engine::EngineError>,
        ) {
        }
    }

    #[test]
    fn the_field_reads_what_field_suggest_answers() {
        let mut state = BrowserState::default();
        let url = SiteUrl::parse("https://example.com/docs").unwrap();
        state.history.record(&url, "Example docs", Millis(1_000));
        let mut engine = Engine::new(
            Registry::build(cmds::all()).unwrap(),
            state,
            Arc::new(crate::wiring::SystemClock),
        );
        let out = engine
            .execute(
                "field.suggest",
                json!({ "text": "exam" }),
                Call::ui(),
                &mut NoWeb,
                &mut NoHost,
            )
            .unwrap();
        let Outcome::Ready(answer) = out else {
            panic!("field.suggest is a query");
        };
        let lines = lines_of(Some(answer));
        assert!(
            lines
                .iter()
                .any(|l| matches!(l, Line::Url { url, .. } if url.contains("example.com"))),
            "{lines:?}"
        );
        assert!(matches!(lines.last(), Some(Line::Search { query }) if query == "exam"));
        assert_eq!(
            lines.last().unwrap().command(),
            ("field.submit", json!({ "text": "exam" }))
        );
        assert_eq!(lines_of(Some(json!("nope"))), Vec::new());
        assert_eq!(lines_of(None), Vec::new());
    }

    /// P3e: the note Search Tabs shows is dim, cannot be chosen or clicked, and never comes from
    /// the wire. (Mutation: `picks` true for a note.)
    #[test]
    fn a_note_is_not_a_line_to_pick() {
        let note = Line::Note {
            text: NO_OTHER_TABS.to_owned(),
        };
        assert!(!note.picks());
        assert_eq!(note.texts().0.to_string(), "No other open tabs");
        for line in [
            Line::Search {
                query: "q".to_owned(),
            },
            Line::OpenTab {
                id: TabId(1),
                title: "T".to_owned(),
            },
        ] {
            assert!(line.picks());
        }
        assert_eq!(
            lines_of(Some(json!([{ "type": "note", "text": "x" }]))),
            Vec::new(),
            "a note is not read from an answer"
        );
        // The row's click and its chosen look are behind `picks`.
        let source = include_str!("suggestions.rs");
        let render = &source[source.find("impl Render for Suggestions").unwrap()..];
        assert!(render.contains(".when(picks, |row| {"));
        assert!(render.contains(".when(chosen && picks,"));
    }

    #[test]
    fn an_open_tab_line_selects_the_tab() {
        let line: Line =
            serde_json::from_value(json!({ "type": "openTab", "id": 4, "title": "Four" })).unwrap();
        assert_eq!(line.command(), ("tab.select", json!({ "id": 4 })));
        assert_eq!(panel_height(0), px(2. * PAD));
        assert_eq!(panel_height(2), px(2. * ROW + 2. * PAD));
    }
}
