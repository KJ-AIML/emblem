//! The lists of the menu bar built from the state (P3e decision 10): History > Recently Visited,
//! History > Recently Closed and Bookmarks > All Bookmarks. `menu.rs` builds each as an empty
//! submenu with the names here; after every bar build `attach_all` gives each its lazy filler
//! (`emblem_sys_mac::lazy_menu::attach`), whose rows are read from the browser's state only when
//! the menu opens. R4: the rows come from the history and the reopen list, which never hold a
//! private tab's page (nor a bench tab's).
//!
//! The rows are built by pure functions over `&BrowserState` (`recently_visited`,
//! `recently_closed`, `bookmarks`), tested without AppKit. A build gives each clickable row a tag
//! and notes in `Lists` what a click on it does (`Pick`); a click looks the tag up and runs the
//! command `command_for` names, through the browser, as a window's click (`Browser::ui`: a row whose
//! closed tab or bookmark went away meanwhile shows the engine's notice). Each list has its own
//! tags (the list in the top bits, a count below), so building one never makes another's rows
//! stale; a list's tags are made again each time its menu opens.
//!
//! The provider and the click reach the app through an `AsyncApp` handle, as GPUI's own menu
//! callbacks do (`menuWillOpen:`, `validateMenuItem:`): the state is read when the menu opens and
//! never kept. Each runs under `trampoline::guard`; if the app cannot be borrowed at that moment
//! (AppKit opened the menu inside a GPUI update) the guard catches it and the list shows its one
//! disabled row.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::platform::sys::lazy_menu::{self, LazyItem, LazyKind};
use crate::platform::sys::trampoline;
use emblem_domain::BrowserState;
use emblem_domain::bookmarks::{BookmarkId, BookmarkTree, Kind};
use emblem_primitives::{SiteUrl, TabId};
use gpui::{App, AsyncApp, Entity, WeakEntity};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::wiring::log;

/// History > Recently Visited: the last 8 pages.
pub const RECENTLY_VISITED: &str = "Recently Visited";

/// History > Recently Closed: up to 10 of the reopen list, newest first.
pub const RECENTLY_CLOSED: &str = "Recently Closed";

/// Bookmarks > All Bookmarks: the tree, folders as submenus.
pub const ALL_BOOKMARKS: &str = "All Bookmarks";

/// The top menus the three submenus are in (`menu.rs`'s names).
const HISTORY_MENU: &str = "History";
const BOOKMARKS_MENU: &str = "Bookmarks";

/// How many pages Recently Visited lists (Search's 8).
pub const VISITED_ROWS: usize = 8;
/// How many closed tabs Recently Closed lists (Search's 10).
pub const CLOSED_ROWS: usize = 10;
/// How many rows a bookmarks folder lists before "Show All Bookmarks…".
pub const FOLDER_ROWS: usize = 200;
/// The longest a row's title is, in characters (the ellipsis included).
pub const TITLE_CHARS: usize = 60;

/// What an empty list says.
pub const NOTHING_YET: &str = "Nothing yet";
/// The last row of a folder with more than `FOLDER_ROWS`: the Bookmarks page.
pub const SHOW_ALL_BOOKMARKS: &str = "Show All Bookmarks\u{2026}";
/// What a row for a closed blank tab says (its label is empty).
const NEW_TAB: &str = "New Tab";
/// What the Bar folder is called in the menu (the tree calls it "Bar").
const BAR_TITLE: &str = "Bookmarks Bar";

/// What a click on a row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// Opens the page in the selected tab (`tab.navigate`), or in a new tab with none selected.
    Navigate(SiteUrl),
    /// Brings back that closed tab (`tab.reopen {tab}`).
    Reopen(TabId),
    /// Opens an internal page (`page.open {page}`).
    Page(&'static str),
}

/// One row of a list, before it has a tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Pick {
        title: String,
        pick: Pick,
    },
    /// A bookmarks folder: a submenu, filled when it opens.
    Folder {
        title: String,
        id: BookmarkId,
    },
    Disabled(String),
    Separator,
}

/// The three lists, by the top bits of their tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    Visited,
    Closed,
    Bookmarks,
}

/// Where a tag's list is.
const LIST_SHIFT: u32 = 48;
/// The bits of a tag below its list.
const SEQ_MASK: u64 = (1 << LIST_SHIFT) - 1;

impl List {
    fn of(tag: u64) -> Option<List> {
        match tag >> LIST_SHIFT {
            1 => Some(List::Visited),
            2 => Some(List::Closed),
            3 => Some(List::Bookmarks),
            _ => None,
        }
    }

    /// The list's root key: the tag of its submenu in the bar.
    const fn root(self) -> u64 {
        let top: u64 = match self {
            List::Visited => 1,
            List::Closed => 2,
            List::Bookmarks => 3,
        };
        top << LIST_SHIFT
    }

    fn index(self) -> usize {
        match self {
            List::Visited => 0,
            List::Closed => 1,
            List::Bookmarks => 2,
        }
    }
}

/// The root keys `attach_all` gives the three submenus.
pub const ROOT_VISITED: u64 = List::Visited.root();
pub const ROOT_CLOSED: u64 = List::Closed.root();
pub const ROOT_BOOKMARKS: u64 = List::Bookmarks.root();

/// One list's tags: what each `Pick` row does and which folder each `Submenu` row is.
#[derive(Debug, Default)]
struct Table {
    next: u64,
    picks: BTreeMap<u64, Pick>,
    folders: BTreeMap<u64, BookmarkId>,
}

/// The tags of the three lists, filled as their menus open.
#[derive(Debug, Default)]
pub struct Lists {
    tables: [Table; 3],
}

impl Lists {
    /// The rows of the submenu whose key is `key` (a root key, or a folder row's tag), with their
    /// tags. A root's build forgets that list's old tags (its menu is built anew); a folder's
    /// build adds to them (its parent's rows stay on screen). An unknown key: the one disabled row.
    pub fn rows(&mut self, key: u64, state: &BrowserState) -> Vec<LazyItem> {
        let Some(list) = List::of(key) else {
            return nothing_yet();
        };
        let root = key & SEQ_MASK == 0;
        let rows = match (list, root) {
            (List::Visited, true) => recently_visited(state),
            (List::Closed, true) => recently_closed(state),
            (List::Bookmarks, true) => bookmarks(state, BookmarkTree::ROOT),
            (List::Bookmarks, false) => {
                let folder = self.tables[list.index()].folders.get(&key).copied();
                match folder {
                    Some(folder) => bookmarks(state, folder),
                    None => return nothing_yet(),
                }
            }
            (List::Visited | List::Closed, false) => return nothing_yet(),
        };
        let table = &mut self.tables[list.index()];
        if root {
            // Its old rows are forgotten, but the numbers go on: a stale item (held from an
            // earlier fill) names no row of this one.
            *table = Table {
                next: table.next,
                ..Table::default()
            };
        }
        rows.into_iter().map(|row| table.item(list, row)).collect()
    }

    /// What a click on the row tagged `tag` does, if the tag is one of the last builds'.
    pub fn pick(&self, tag: u64) -> Option<&Pick> {
        let list = List::of(tag)?;
        self.tables[list.index()].picks.get(&tag)
    }
}

impl Table {
    fn tag(&mut self, list: List) -> u64 {
        self.next = (self.next + 1) & SEQ_MASK;
        if self.next == 0 {
            self.next = 1;
        }
        list.root() | self.next
    }

    fn item(&mut self, list: List, row: Row) -> LazyItem {
        match row {
            Row::Pick { title, pick } => {
                let tag = self.tag(list);
                self.picks.insert(tag, pick);
                LazyItem {
                    title,
                    kind: LazyKind::Pick(tag),
                }
            }
            Row::Folder { title, id } => {
                let tag = self.tag(list);
                self.folders.insert(tag, id);
                LazyItem {
                    title,
                    kind: LazyKind::Submenu(tag),
                }
            }
            Row::Disabled(title) => LazyItem {
                title,
                kind: LazyKind::Disabled,
            },
            Row::Separator => LazyItem {
                title: String::new(),
                kind: LazyKind::Separator,
            },
        }
    }
}

/// The one row of an empty list.
fn nothing_yet() -> Vec<LazyItem> {
    vec![LazyItem {
        title: NOTHING_YET.to_owned(),
        kind: LazyKind::Disabled,
    }]
}

/// `rows`, or the one disabled row when there are none.
fn or_nothing_yet(rows: Vec<Row>) -> Vec<Row> {
    if rows.is_empty() {
        vec![Row::Disabled(NOTHING_YET.to_owned())]
    } else {
        rows
    }
}

/// `text` as a row's title: only what draws (`spaces::shown_text`: no direction override, no
/// zero-width or control character, so a title cannot read the wrong way round or break the row),
/// trimmed, cut to `TITLE_CHARS` characters, the last an ellipsis when it was cut; blank is `""`.
pub fn cut(text: &str) -> String {
    let shown = emblem_domain::spaces::shown_text(text);
    let text = shown.trim();
    if text.chars().count() <= TITLE_CHARS {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(TITLE_CHARS - 1).collect();
    out.push('\u{2026}');
    out
}

/// A page's row title: its title, else its host without `www.`, else its address.
fn page_title(title: &str, url: &SiteUrl) -> String {
    let title = cut(title);
    if !title.is_empty() {
        return title;
    }
    match url.host_str() {
        Some(host) if !host.is_empty() => cut(host.strip_prefix("www.").unwrap_or(host)),
        _ => cut(&url.display_without_credentials()),
    }
}

/// History > Recently Visited: the last `VISITED_ROWS` pages, newest first; a click opens one.
pub fn recently_visited(state: &BrowserState) -> Vec<Row> {
    or_nothing_yet(
        state
            .history
            .recent(VISITED_ROWS)
            .into_iter()
            .map(|e| Row::Pick {
                title: page_title(&e.title, &e.url),
                pick: Pick::Navigate(e.url.clone()),
            })
            .collect(),
    )
}

/// History > Recently Closed: up to `CLOSED_ROWS` of the reopen list, newest first, each by its
/// tab's label (the name the person gave it, else its title or host); a click reopens that tab.
pub fn recently_closed(state: &BrowserState) -> Vec<Row> {
    or_nothing_yet(
        state
            .strip
            .closed
            .iter()
            .rev()
            .take(CLOSED_ROWS)
            .map(|c| {
                let label = cut(c.tab.label());
                Row::Pick {
                    title: if label.is_empty() {
                        NEW_TAB.to_owned()
                    } else {
                        label
                    },
                    pick: Pick::Reopen(c.tab.id),
                }
            })
            .collect(),
    )
}

/// Bookmarks > All Bookmarks (and each folder in it): the folder's children in order, folders as
/// submenus, at most `FOLDER_ROWS`, then a line and "Show All Bookmarks…" when there are more. At
/// the top an empty Bar is left out (it would be a folder of nothing).
pub fn bookmarks(state: &BrowserState, folder: BookmarkId) -> Vec<Row> {
    let tree = &state.bookmarks;
    let children: Vec<BookmarkId> = tree
        .children(folder)
        .iter()
        .copied()
        .filter(|id| {
            !(folder == BookmarkTree::ROOT
                && *id == BookmarkTree::BAR
                && tree.children(BookmarkTree::BAR).is_empty())
        })
        .collect();
    let mut rows: Vec<Row> = children
        .iter()
        .take(FOLDER_ROWS)
        .filter_map(|id| {
            let item = tree.get(*id)?;
            Some(match &item.kind {
                Kind::Folder(_) => Row::Folder {
                    title: if *id == BookmarkTree::BAR {
                        BAR_TITLE.to_owned()
                    } else {
                        cut(&item.title)
                    },
                    id: *id,
                },
                Kind::Link(url) => Row::Pick {
                    title: page_title(&item.title, url),
                    pick: Pick::Navigate(url.clone()),
                },
            })
        })
        .collect();
    if children.len() > FOLDER_ROWS {
        rows.push(Row::Separator);
        rows.push(Row::Pick {
            title: SHOW_ALL_BOOKMARKS.to_owned(),
            pick: Pick::Page("bookmarks"),
        });
    }
    or_nothing_yet(rows)
}

/// The command a click on a `pick` row runs, in `state`: a page opens in the selected tab, or in a
/// new tab when none is selected.
pub fn command_for(pick: &Pick, state: &BrowserState) -> (&'static str, Value) {
    match pick {
        Pick::Navigate(url) => {
            let url = url.display_without_credentials();
            match state.strip.selected {
                Some(id) => ("tab.navigate", json!({ "id": id.0, "url": url })),
                None => ("tab.new", json!({ "url": url })),
            }
        }
        Pick::Reopen(tab) => ("tab.reopen", json!({ "tab": tab.0 })),
        Pick::Page(page) => ("page.open", json!({ "page": page })),
    }
}

/// Attaches the lazy filler to each of the three submenus of the bar just set. A submenu that is
/// not there (or AppKit off the main thread, in a test) is logged and stays empty.
pub fn attach_all(browser: &Entity<Browser>, cx: &mut App) {
    let lists = Rc::new(RefCell::new(Lists::default()));
    let async_cx = cx.to_async();
    let weak = browser.downgrade();
    let provider: lazy_menu::Provider = {
        let (lists, async_cx, weak) = (lists.clone(), async_cx.clone(), weak.clone());
        Rc::new(move |key| {
            trampoline::guard(|| Some(rows_now(&async_cx, &weak, &lists, key)))
                .flatten()
                .unwrap_or_else(nothing_yet)
        })
    };
    let on_pick: lazy_menu::OnPick =
        Rc::new(move |tag| trampoline::guard(|| pick_now(&async_cx, &weak, &lists, tag)));
    for (menu, submenu, root) in [
        (HISTORY_MENU, RECENTLY_VISITED, ROOT_VISITED),
        (HISTORY_MENU, RECENTLY_CLOSED, ROOT_CLOSED),
        (BOOKMARKS_MENU, ALL_BOOKMARKS, ROOT_BOOKMARKS),
    ] {
        if !lazy_menu::attach(menu, submenu, root, provider.clone(), on_pick.clone()) {
            log(&format!("menu lists: {menu} > {submenu} not attached"));
        }
    }
}

/// The rows of `key` as the state is now. `None` once the browser is gone.
fn rows_now(
    cx: &AsyncApp,
    browser: &WeakEntity<Browser>,
    lists: &RefCell<Lists>,
    key: u64,
) -> Option<Vec<LazyItem>> {
    cx.update(|cx| {
        let browser = browser.upgrade()?;
        let mut lists = lists.try_borrow_mut().ok()?;
        Some(lists.rows(key, browser.read(cx).state()))
    })
}

/// Runs what the row tagged `tag` does, as a click in the window (a notice says why it could not).
fn pick_now(cx: &AsyncApp, browser: &WeakEntity<Browser>, lists: &RefCell<Lists>, tag: u64) {
    let Some(pick) = lists.try_borrow().ok().and_then(|l| l.pick(tag).cloned()) else {
        return;
    };
    cx.update(|cx| {
        let Some(browser) = browser.upgrade() else {
            return;
        };
        with_browser(&browser, cx, |b, cx| {
            let (id, params) = command_for(&pick, b.state());
            b.ui(id, params, cx);
        });
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use emblem_engine::{Call, Engine, EngineError, Outcome, Registry, WebEvent, cmds};
    use emblem_primitives::ErrorCode;
    use emblem_testkit::{FakeClock, FakeHost, FakeWeb};

    use super::*;

    struct World {
        engine: Engine,
        web: FakeWeb,
        host: FakeHost,
        clock: Arc<FakeClock>,
    }

    impl World {
        fn new() -> World {
            World::with(BrowserState::default())
        }

        fn test_world() -> World {
            World::with(BrowserState {
                world_is_test: true,
                ..BrowserState::default()
            })
        }

        fn with(state: BrowserState) -> World {
            let clock = Arc::new(FakeClock::new(0));
            World {
                engine: Engine::new(Registry::build(cmds::all()).unwrap(), state, clock.clone()),
                web: FakeWeb::new(),
                host: FakeHost::new(),
                clock,
            }
        }

        fn run(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
            match self
                .engine
                .execute(id, params, call, &mut self.web, &mut self.host)?
            {
                Outcome::Ready(v) => Ok(v),
                Outcome::Pending(_) => panic!("{id} is pending"),
            }
        }

        fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
            self.run(id, params, Call::ui())
        }

        fn state(&self) -> &BrowserState {
            self.engine.snapshot()
        }

        fn open(&mut self, url: &str) -> TabId {
            let out = self.ui("tab.new", json!({ "url": url })).unwrap();
            serde_json::from_value(out["id"].clone()).unwrap()
        }

        /// The page `url` titled `title` commits and loads in `tab` at `at` ms.
        fn visit(&mut self, tab: TabId, at: u64, url: &str, title: &str) {
            self.clock.set(at);
            for e in [
                WebEvent::Committed {
                    tab,
                    url: SiteUrl::parse(url).unwrap(),
                },
                WebEvent::LoadFinished { tab },
                WebEvent::Title {
                    tab,
                    title: title.to_owned(),
                },
            ] {
                self.engine
                    .on_web_event(e, &mut self.web, &mut self.host)
                    .unwrap();
            }
        }

        fn close(&mut self, tab: TabId) {
            self.ui("tab.close", json!({ "id": tab.0 })).unwrap();
        }

        /// What a click on `item` runs, through the table `lists` built.
        fn click(&mut self, lists: &Lists, item: &LazyItem) -> Result<Value, EngineError> {
            let LazyKind::Pick(tag) = item.kind else {
                panic!("{item:?} is not clickable");
            };
            let pick = lists.pick(tag).unwrap().clone();
            let (id, params) = command_for(&pick, self.state());
            self.ui(id, params)
        }
    }

    fn titles(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::Pick { title, .. } | Row::Folder { title, .. } | Row::Disabled(title) => {
                    title.clone()
                }
                Row::Separator => "-".to_owned(),
            })
            .collect()
    }

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    #[test]
    fn recently_visited_is_the_last_eight_newest_first() {
        let mut state = BrowserState::default();
        for n in 0..12_u64 {
            state.history.record(
                &url(&format!("https://p{n}.example/")),
                &format!("Page {n}"),
                emblem_primitives::Millis(100 + n),
            );
        }
        let rows = recently_visited(&state);
        assert_eq!(
            titles(&rows),
            [
                "Page 11", "Page 10", "Page 9", "Page 8", "Page 7", "Page 6", "Page 5", "Page 4"
            ]
        );
        assert_eq!(
            rows[0],
            Row::Pick {
                title: "Page 11".to_owned(),
                pick: Pick::Navigate(url("https://p11.example/")),
            }
        );
    }

    #[test]
    fn a_page_without_a_title_is_its_host_without_www_and_long_titles_are_cut() {
        let mut state = BrowserState::default();
        let long = "A".repeat(80);
        state.history.record(
            &url("https://www.quiet.example/a"),
            "",
            emblem_primitives::Millis(1),
        );
        state.history.record(
            &url("https://long.example/"),
            &long,
            emblem_primitives::Millis(2),
        );
        state.history.record(
            &url("https://sixty.example/"),
            &"B".repeat(60),
            emblem_primitives::Millis(3),
        );
        let rows = titles(&recently_visited(&state));
        assert_eq!(rows[2], "quiet.example");
        assert_eq!(rows[1].chars().count(), TITLE_CHARS);
        assert_eq!(rows[1], format!("{}\u{2026}", "A".repeat(59)));
        // Exactly 60: not cut.
        assert_eq!(rows[0], "B".repeat(60));
        assert_eq!(cut("  x  "), "x");
    }

    #[test]
    fn an_empty_list_is_one_disabled_row() {
        let state = BrowserState::default();
        for rows in [
            recently_visited(&state),
            recently_closed(&state),
            bookmarks(&state, BookmarkTree::ROOT),
        ] {
            assert_eq!(rows, [Row::Disabled(NOTHING_YET.to_owned())]);
        }
        let mut lists = Lists::default();
        let items = lists.rows(ROOT_CLOSED, &state);
        assert_eq!(
            items,
            [LazyItem {
                title: NOTHING_YET.to_owned(),
                kind: LazyKind::Disabled
            }]
        );
        // A key that is no list's.
        assert_eq!(lists.rows(7, &state), items);
    }

    #[test]
    fn recently_closed_is_ten_of_twenty_newest_first() {
        let mut w = World::new();
        let keep = w.open("https://keep.example/");
        let mut closed = Vec::new();
        for n in 0..20 {
            let id = w.open(&format!("https://c{n}.example/"));
            w.visit(
                id,
                10 + n,
                &format!("https://c{n}.example/"),
                &format!("C{n}"),
            );
            closed.push(id);
        }
        for id in &closed {
            w.close(*id);
        }
        let rows = recently_closed(w.state());
        assert_eq!(rows.len(), CLOSED_ROWS);
        let want: Vec<String> = (10..20).rev().map(|n| format!("C{n}")).collect();
        assert_eq!(titles(&rows), want);
        assert_eq!(
            rows[1],
            Row::Pick {
                title: "C18".to_owned(),
                pick: Pick::Reopen(closed[18]),
            }
        );
        assert!(w.state().strip.get(keep).is_some());
    }

    #[test]
    fn a_renamed_closed_tab_shows_its_name() {
        // The state as `tab.rename` leaves it (Stream B builds the command): the label is the name.
        let mut w = World::new();
        let _keep = w.open("https://keep.example/");
        let id = w.open("https://named.example/");
        w.visit(id, 5, "https://named.example/", "Title");
        w.close(id);
        let mut state = w.state().clone();
        state.strip.closed[0].tab.name = Some("Work".to_owned());
        assert_eq!(titles(&recently_closed(&state)), ["Work"]);
        // A closed blank tab has no label: it reads as a new tab.
        state.strip.closed[0].tab.name = None;
        state.strip.closed[0].tab.title = String::new();
        state.strip.closed[0].tab.url = None;
        assert_eq!(titles(&recently_closed(&state)), [NEW_TAB]);
    }

    #[test]
    fn bookmarks_list_folders_as_submenus_and_stop_at_two_hundred() {
        let mut state = BrowserState::default();
        let tree = &mut state.bookmarks;
        let folder = tree.new_folder(BookmarkTree::ROOT, "Work").unwrap();
        tree.add(folder, "Inside", &url("https://inside.example/"))
            .unwrap();
        for n in 0..204 {
            tree.add(
                BookmarkTree::ROOT,
                &format!("B{n}"),
                &url(&format!("https://b{n}.example/")),
            )
            .unwrap();
        }
        let rows = bookmarks(&state, BookmarkTree::ROOT);
        // The empty Bar is left out: the folder, then 199 links, the line, Show All.
        assert_eq!(rows.len(), FOLDER_ROWS + 2);
        assert_eq!(
            rows[0],
            Row::Folder {
                title: "Work".to_owned(),
                id: folder
            }
        );
        assert_eq!(titles(&rows[1..2]), ["B0"]);
        assert_eq!(titles(&rows[FOLDER_ROWS - 1..FOLDER_ROWS]), ["B198"]);
        assert_eq!(rows[FOLDER_ROWS], Row::Separator);
        assert_eq!(
            rows[FOLDER_ROWS + 1],
            Row::Pick {
                title: SHOW_ALL_BOOKMARKS.to_owned(),
                pick: Pick::Page("bookmarks"),
            }
        );
        assert_eq!(command_for(&Pick::Page("bookmarks"), &state).0, "page.open");
        // The folder's own rows, through the folder row's tag.
        let mut lists = Lists::default();
        let items = lists.rows(ROOT_BOOKMARKS, &state);
        let LazyKind::Submenu(work) = items[0].kind else {
            panic!("{:?}", items[0]);
        };
        let inside = lists.rows(work, &state);
        assert_eq!(inside[0].title, "Inside");
        // The root's tags are still good after the folder opened.
        let LazyKind::Pick(first) = items[1].kind else {
            panic!("{:?}", items[1]);
        };
        assert_eq!(
            lists.pick(first),
            Some(&Pick::Navigate(url("https://b0.example/")))
        );
        // The Bar once it has something: first, by its menu name.
        state
            .bookmarks
            .add(
                BookmarkTree::BAR,
                "On the bar",
                &url("https://bar.example/"),
            )
            .unwrap();
        assert_eq!(
            titles(&bookmarks(&state, BookmarkTree::ROOT)[..1]),
            [BAR_TITLE]
        );
        // 200 exactly: no Show All.
        let mut exact = BrowserState::default();
        for n in 0..FOLDER_ROWS {
            exact
                .bookmarks
                .add(
                    BookmarkTree::ROOT,
                    &format!("E{n}"),
                    &url(&format!("https://e{n}.example/")),
                )
                .unwrap();
        }
        assert_eq!(bookmarks(&exact, BookmarkTree::ROOT).len(), FOLDER_ROWS);
    }

    #[test]
    fn a_private_or_bench_tabs_page_is_in_no_list() {
        // R4: a private tab opened through the commands, a page visited in it, the tab closed.
        let mut w = World::new();
        let _keep = w.open("https://keep.example/");
        let out = w.ui("tab.newPrivate", json!({})).unwrap();
        let private: TabId = serde_json::from_value(out["id"].clone()).unwrap();
        w.ui(
            "tab.navigate",
            json!({ "id": private.0, "url": "https://secret.example/" }),
        )
        .unwrap();
        w.visit(private, 50, "https://secret.example/", "Secret");
        w.close(private);
        // A bench tab in a test world: a script's tab, its visit and its close.
        let mut t = World::test_world();
        let _keep = t.open("https://keep.example/");
        let out = t
            .run(
                "tab.new",
                json!({ "url": "https://bench.example/" }),
                Call::script(),
            )
            .unwrap();
        let bench: TabId = serde_json::from_value(out["id"].clone()).unwrap();
        t.visit(bench, 60, "https://bench.example/", "Bench");
        t.run("tab.close", json!({ "id": bench.0 }), Call::script())
            .unwrap();
        for (state, page) in [(w.state(), "secret"), (t.state(), "bench")] {
            let mut lists = Lists::default();
            for root in [ROOT_VISITED, ROOT_CLOSED, ROOT_BOOKMARKS] {
                for item in lists.rows(root, state) {
                    assert!(!item.title.to_lowercase().contains(page), "{item:?}");
                }
            }
            let every_pick = format!("{:?}", lists);
            assert!(!every_pick.contains(page), "{every_pick}");
        }
    }

    #[test]
    fn each_tag_runs_the_command_of_its_row() {
        let mut w = World::new();
        let a = w.open("https://a.example/");
        w.visit(a, 10, "https://a.example/", "A");
        let b = w.open("https://b.example/");
        w.visit(b, 20, "https://b.example/", "B");
        w.close(b);
        let mut lists = Lists::default();
        let visited = lists.rows(ROOT_VISITED, w.state());
        let closed = lists.rows(ROOT_CLOSED, w.state());
        // Different lists never share a tag.
        assert_ne!(visited[0].kind, closed[0].kind);
        let selected = w.state().strip.selected.unwrap();
        let LazyKind::Pick(tag) = visited[1].kind else {
            panic!()
        };
        assert_eq!(
            command_for(lists.pick(tag).unwrap(), w.state()),
            (
                "tab.navigate",
                json!({ "id": selected.0, "url": "https://a.example/" })
            )
        );
        let LazyKind::Pick(tag) = closed[0].kind else {
            panic!()
        };
        assert_eq!(
            command_for(lists.pick(tag).unwrap(), w.state()),
            ("tab.reopen", json!({ "tab": b.0 }))
        );
        // With nothing selected a page opens in a new tab.
        let mut none = w.state().clone();
        none.strip.selected = None;
        assert_eq!(
            command_for(&Pick::Navigate(url("https://a.example/")), &none),
            ("tab.new", json!({ "url": "https://a.example/" }))
        );
        // A click on Recently Closed brings back that tab.
        let out = w.click(&lists, &closed[0]).unwrap();
        assert_eq!(out["id"], json!(b.0));
        assert_eq!(w.state().strip.selected, Some(b));
        // A root's next build forgets its old tags; the other list's stay.
        let _again = lists.rows(ROOT_CLOSED, w.state());
        assert_eq!(lists.pick(tag), None);
        let LazyKind::Pick(visit_tag) = visited[0].kind else {
            panic!()
        };
        assert!(lists.pick(visit_tag).is_some());
    }

    #[test]
    fn a_stale_rows_tag_names_no_row_of_a_later_build() {
        // L3: an item held from an earlier fill (the Help menu's search, an accessibility client)
        // and pressed after the menu was filled again: its tag must be "not found", not the new
        // row with the same number.
        let mut state = BrowserState::default();
        for n in 0..3_u64 {
            state.history.record(
                &url(&format!("https://p{n}.example/")),
                &format!("Page {n}"),
                emblem_primitives::Millis(10 + n),
            );
        }
        let mut lists = Lists::default();
        let first = lists.rows(ROOT_VISITED, &state);
        let again = lists.rows(ROOT_VISITED, &state);
        for (old, new) in first.iter().zip(&again) {
            let (LazyKind::Pick(old), LazyKind::Pick(new)) = (old.kind, new.kind) else {
                panic!("{old:?} {new:?}");
            };
            assert_ne!(old, new, "a tag is never reused across builds");
            assert_eq!(lists.pick(old), None);
            assert!(lists.pick(new).is_some());
        }
    }

    #[test]
    fn row_titles_lose_direction_zero_width_and_control_characters() {
        // L4: a page title that would read backwards, or draw a broken row.
        assert_eq!(cut("\u{202E}moc.knab"), "moc.knab");
        assert_eq!(cut("a\u{2066}b\u{2069}c\u{200B}d\u{FEFF}"), "abcd");
        assert_eq!(cut("Tab\there\nnow\u{7}"), "Tabherenow");
        assert_eq!(cut(" \u{202D} "), "");
        // A joiner inside an emoji stays (one cleaning rule, the space names').
        assert_eq!(
            cut("\u{1F469}\u{200D}\u{1F4BB}"),
            "\u{1F469}\u{200D}\u{1F4BB}"
        );
        let mut state = BrowserState::default();
        state.history.record(
            &url("https://bank.example/"),
            "\u{202E}moc.knab",
            emblem_primitives::Millis(1),
        );
        state
            .bookmarks
            .add(
                BookmarkTree::ROOT,
                "Wo\u{202E}rk",
                &url("https://b.example/"),
            )
            .unwrap();
        assert_eq!(titles(&recently_visited(&state)), ["moc.knab"]);
        assert_eq!(titles(&bookmarks(&state, BookmarkTree::ROOT)), ["Work"]);
        // Nothing visible left of a title: the host stands in.
        let mut blank = BrowserState::default();
        blank.history.record(
            &url("https://host.example/"),
            "\u{202E}\u{200B}",
            emblem_primitives::Millis(1),
        );
        assert_eq!(titles(&recently_visited(&blank)), ["host.example"]);
    }

    #[test]
    fn a_click_on_a_tab_reopened_meanwhile_is_not_found() {
        let mut w = World::new();
        let _keep = w.open("https://keep.example/");
        let gone = w.open("https://gone.example/");
        w.close(gone);
        let mut lists = Lists::default();
        let closed = lists.rows(ROOT_CLOSED, w.state());
        // ⇧⌘T while the menu's rows are still the old ones.
        w.ui("tab.reopen", json!({})).unwrap();
        let err = w.click(&lists, &closed[0]).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
    }

    #[test]
    #[ignore = "a timing bound: the controller runs it on a quiet machine"]
    fn a_list_of_ten_thousand_pages_opens_fast() {
        let mut state = BrowserState::default();
        for n in 0..10_000_u64 {
            state.history.record(
                &url(&format!("https://p{n}.example/")),
                "Page",
                emblem_primitives::Millis(n),
            );
        }
        for n in 0..2_000 {
            state
                .bookmarks
                .add(
                    BookmarkTree::ROOT,
                    "B",
                    &url(&format!("https://b{n}.example/")),
                )
                .unwrap();
        }
        let mut lists = Lists::default();
        let start = std::time::Instant::now();
        let visited = lists.rows(ROOT_VISITED, &state);
        let marks = lists.rows(ROOT_BOOKMARKS, &state);
        let took = start.elapsed();
        assert_eq!(
            (visited.len(), marks.len()),
            (VISITED_ROWS, FOLDER_ROWS + 2)
        );
        assert!(took.as_millis() < 50, "{took:?}");
    }

    #[test]
    fn the_bar_has_the_three_submenus_where_attach_all_looks() {
        let bar = crate::menu::menus();
        for (menu, submenu) in [
            (HISTORY_MENU, RECENTLY_VISITED),
            (HISTORY_MENU, RECENTLY_CLOSED),
            (BOOKMARKS_MENU, ALL_BOOKMARKS),
        ] {
            let top = bar.iter().find(|m| m.name == menu).unwrap();
            assert!(
                top.items.iter().any(
                    |i| matches!(i, gpui::MenuItem::Submenu(sub) if sub.name == submenu && sub.items.is_empty())
                ),
                "{menu} > {submenu}"
            );
        }
    }
}
