//! Clear History really erases, end to end and through the public API only: real `Event`s go
//! through `BrowserState::apply` and `Persisted::from_event` into a `Writer` on a temporary
//! profile; after the clear and the writer's shutdown, every byte under the profile folder is read
//! and no address, title, icon site or download origin of the cleared pages is in it.
//!
//! A file scan alone proves nothing unless the file held the marker before: the test checks that
//! first, with the same scan.

use std::error::Error;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;
use std::time::Duration;

use emblem_domain::{BrowserState, DownloadEntry, DownloadState, Event, IconKey, Tab};
use emblem_primitives::{DownloadId, Millis, SiteUrl, TabId};
use emblem_store::{Persisted, Store, Writer};
use emblem_testkit::{FakeClock, png_1x1};

type Res<T> = Result<T, Box<dyn Error>>;

fn random_hex() -> String {
    let word = || {
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
    };
    format!("{:016x}{:016x}", word(), word())
}

fn url(s: &str) -> Res<SiteUrl> {
    Ok(SiteUrl::parse(s)?)
}

/// Every file under `dir`, whole.
fn all_files(dir: &Path) -> Res<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d)? {
            let path = entry?.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push((path.display().to_string(), fs::read(&path)?));
            }
        }
    }
    Ok(out)
}

fn found_in(dir: &Path, marker: &str) -> Res<Vec<String>> {
    Ok(all_files(dir)?
        .into_iter()
        .filter(|(_, bytes)| bytes.windows(marker.len()).any(|w| w == marker.as_bytes()))
        .map(|(path, _)| path)
        .collect())
}

/// The engine's two steps for each event, into a writer that writes at once.
struct Engine {
    state: BrowserState,
    writer: emblem_store::WriterHandle,
    submitted: u64,
    stats: emblem_store::WriterStats,
}

impl Engine {
    fn new(dir: &Path) -> Res<Engine> {
        let writer = Writer::spawn(Store::open(dir)?, Duration::ZERO);
        let stats = writer.stats();
        Ok(Engine {
            state: BrowserState::default(),
            writer,
            submitted: 0,
            stats,
        })
    }

    fn emit(&mut self, event: Event) {
        self.state.apply(&event);
        if let Some(record) = Persisted::from_event(&event, &self.state) {
            self.writer.submit(record);
            self.submitted += 1;
        }
    }

    /// Waits until the writer has written everything submitted so far (the clear counts as
    /// done when it has compacted: it is the next write or the shutdown that follows).
    fn settle(&self) -> Res<()> {
        let start = std::time::Instant::now();
        while self.stats.records() < self.submitted {
            if start.elapsed() > Duration::from_secs(20) {
                return Err("the write never came".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

#[test]
fn cleared_pages_are_nowhere_in_the_profile_folder() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let id = random_hex();
    let host = format!("cleared-marker-{id}.test");
    let title = format!("Cleared title {id}");
    let other_host = format!("other-marker-{id}.test");
    let mut e = Engine::new(dir.path())?;

    // A normal tab that stays on its own page, and the history, an icon and a download of the
    // site the person is about to clear.
    let mut tab = Tab::new(TabId(1), Millis(0));
    tab.url = Some(url("https://example.com/")?);
    e.emit(Event::TabOpened(tab));
    for (i, path) in ["a", "b", "c?q=secret-query"].iter().enumerate() {
        e.emit(Event::Visited {
            tab: TabId(1),
            url: url(&format!("https://alice:pw@{host}/{path}"))?,
            title: title.clone(),
            at: Millis(100 + u64::try_from(i)?),
        });
    }
    e.emit(Event::Visited {
        tab: TabId(1),
        url: url(&format!("https://{other_host}/old"))?,
        title: "Other".to_owned(),
        at: Millis(5),
    });
    e.emit(Event::IconStored {
        tab: TabId(1),
        key: IconKey::of(&url(&format!("https://{host}/"))?).ok_or("no icon key")?,
        png: png_1x1().ok_or("no png")?,
        at: Millis(110),
    });
    e.emit(Event::DownloadStarted {
        tab: TabId(1),
        id: DownloadId(1),
        entry: DownloadEntry {
            name: "report.pdf".to_owned(),
            from: Some(url(&format!("https://{host}/report.pdf"))?),
            path: "/Downloads/report.pdf".to_owned(),
            at: Millis(120),
            state: DownloadState::Finished,
            done: 10,
            total: Some(10),
            private: false,
        },
    });
    e.settle()?;
    // Before the clear the scan finds every marker it looks for after it (so a scan that finds
    // nothing means something): the page, its title, its query, and its icon's site key.
    let site_key = format!("{host}:443");
    for marker in [&host, &title, &"secret-query".to_owned(), &site_key] {
        assert!(
            !found_in(dir.path(), marker)?.is_empty(),
            "{marker} should be on disk before the clear"
        );
    }

    // Clear everything since the start. The state forgets first, then the store is told.
    let before = e.state.history.len();
    e.emit(Event::HistoryCleared {
        since: Millis(0),
        at: Millis(1_000),
    });
    assert_eq!((before, e.state.history.len()), (4, 0));
    assert!(e.state.downloads.entries[&DownloadId(1)].from.is_none());
    assert!(e.state.icons.is_empty());
    // A visit the writer gets after the clear is a new one.
    e.emit(Event::Visited {
        tab: TabId(1),
        url: url(&format!("https://{other_host}/after"))?,
        title: "After".to_owned(),
        at: Millis(2_000),
    });
    e.writer.shutdown()?;

    // The writer has shut down: nothing of the cleared pages is in any file of the profile.
    for marker in [
        &host,
        &title,
        &"secret-query".to_owned(),
        &format!("{host}:443"),
    ] {
        assert_eq!(
            found_in(dir.path(), marker)?,
            Vec::<String>::new(),
            "{marker} is still on disk"
        );
    }
    // The row of the download, its name and the page visited since the clear are what is left.
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(0);
    let history = store.load_history(&clock)?;
    assert_eq!(history.len(), 1);
    assert!(
        history
            .get(&url(&format!("https://{other_host}/after"))?)
            .is_some()
    );
    let downloads = store.load_downloads(&clock)?;
    assert_eq!(downloads.len(), 1);
    assert_eq!(downloads[&DownloadId(1)].from, None);
    assert_eq!(downloads[&DownloadId(1)].name, "report.pdf");
    Ok(())
}

#[test]
fn a_range_clear_takes_what_is_in_the_range_and_leaves_the_rest() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let id = random_hex();
    let old_host = format!("old-marker-{id}.test");
    let old_title = format!("Old title {id}");
    let new_host = format!("new-marker-{id}.test");
    let new_title = format!("New title {id}");
    let new_query = format!("new-query-{id}");
    let mut e = Engine::new(dir.path())?;

    let mut tab = Tab::new(TabId(1), Millis(0));
    tab.url = Some(url("https://example.com/")?);
    e.emit(Event::TabOpened(tab));
    // A page from before the range, with its icon and a download from it; a page inside it.
    e.emit(Event::Visited {
        tab: TabId(1),
        url: url(&format!("https://{old_host}/page"))?,
        title: old_title.clone(),
        at: Millis(100),
    });
    e.emit(Event::IconStored {
        tab: TabId(1),
        key: IconKey::of(&url(&format!("https://{old_host}/"))?).ok_or("no icon key")?,
        png: png_1x1().ok_or("no png")?,
        at: Millis(110),
    });
    e.emit(Event::DownloadStarted {
        tab: TabId(1),
        id: DownloadId(1),
        entry: DownloadEntry {
            name: "old.pdf".to_owned(),
            from: Some(url(&format!("https://{old_host}/old.pdf"))?),
            path: "/Downloads/old.pdf".to_owned(),
            at: Millis(120),
            state: DownloadState::Finished,
            done: 10,
            total: Some(10),
            private: false,
        },
    });
    e.emit(Event::Visited {
        tab: TabId(1),
        url: url(&format!("https://{new_host}/page?q={new_query}"))?,
        title: new_title.clone(),
        at: Millis(5_000),
    });
    e.settle()?;
    // Every marker is on disk before the clear, so a scan that finds one gone means something.
    for marker in [&old_host, &old_title, &new_host, &new_title, &new_query] {
        assert!(
            !found_in(dir.path(), marker)?.is_empty(),
            "{marker} should be on disk before the clear"
        );
    }

    // The last hour, for a clock that reads 6_000: everything since 1_000.
    e.emit(Event::HistoryCleared {
        since: Millis(1_000),
        at: Millis(6_000),
    });
    assert_eq!(e.state.history.len(), 1);
    e.writer.shutdown()?;

    for marker in [&new_host, &new_title, &new_query] {
        assert_eq!(
            found_in(dir.path(), marker)?,
            Vec::<String>::new(),
            "{marker} is still on disk"
        );
    }
    // What is before the range is still there: the page, its icon and the download's origin.
    for marker in [&old_host, &old_title] {
        assert!(
            !found_in(dir.path(), marker)?.is_empty(),
            "{marker} went with a clear that did not reach it"
        );
    }
    let store = Store::open(dir.path())?;
    let clock = FakeClock::new(0);
    let history = store.load_history(&clock)?;
    assert_eq!(history.len(), 1);
    assert!(
        history
            .get(&url(&format!("https://{old_host}/page"))?)
            .is_some()
    );
    assert_eq!(store.load_icons(&clock, &history)?.len(), 1);
    assert!(store.load_downloads(&clock)?[&DownloadId(1)].from.is_some());
    Ok(())
}

#[test]
fn clear_history_keeps_bookmarks() -> Res<()> {
    // Bookmarks are not history: clearing everything erases the pages visited, and the person's
    // bookmarks (even of a page they also visited) are on disk afterwards and load back whole.
    let dir = tempfile::tempdir()?;
    let id = random_hex();
    let host = format!("kept-marker-{id}.test");
    let mut e = Engine::new(dir.path())?;
    let mut tab = Tab::new(TabId(1), Millis(0));
    tab.url = Some(url("https://example.com/")?);
    e.emit(Event::TabOpened(tab));
    e.emit(Event::Visited {
        tab: TabId(1),
        url: url(&format!("https://{host}/page"))?,
        title: "Visited".to_owned(),
        at: Millis(10),
    });
    let mut tree = emblem_domain::BookmarkTree::new();
    tree.add(
        emblem_domain::BookmarkTree::BAR,
        &format!("Saved {id}"),
        &url(&format!("https://{host}/page"))?,
    )?;
    let folder = tree.new_folder(emblem_domain::BookmarkTree::ROOT, "Reading")?;
    tree.add(folder, "Other", &url("https://other.test/")?)?;
    e.emit(Event::BookmarksChanged(Box::new(tree.clone())));
    e.settle()?;
    assert!(
        !found_in(dir.path(), &host)?.is_empty(),
        "the marker must be on disk before the clear"
    );

    e.emit(Event::HistoryCleared {
        since: Millis(0),
        at: Millis(100),
    });
    e.writer.shutdown()?;

    // The visit is gone, the bookmark (which names the same page) is not.
    let store = Store::open(dir.path())?;
    assert_eq!(store.load_history(&FakeClock::new(0))?.len(), 0);
    assert_eq!(store.load_bookmarks(&FakeClock::new(0))?, tree);
    assert!(!found_in(dir.path(), &host)?.is_empty());
    Ok(())
}

#[test]
fn clear_history_keeps_what_the_person_hid() -> Res<()> {
    // The Curtain is not history: clearing everything erases the pages visited, and what the person
    // hid (even on a site they also visited) is on disk afterwards and loads back whole.
    let dir = tempfile::tempdir()?;
    let id = random_hex();
    let host = format!("hidden-marker-{id}.test");
    let mut e = Engine::new(dir.path())?;
    let mut tab = Tab::new(TabId(1), Millis(0));
    tab.url = Some(url(&format!("https://{host}/page"))?);
    e.emit(Event::TabOpened(tab));
    e.emit(Event::Visited {
        tab: TabId(1),
        url: url(&format!("https://{host}/page"))?,
        title: "Visited".to_owned(),
        at: Millis(10),
    });
    e.emit(Event::HiddenAdded {
        tab: TabId(1),
        host: host.clone(),
        rule: emblem_domain::curtain::HiddenRule {
            selector: "#newsletter".to_owned(),
            label: format!("div Sign up {id}"),
            at: Millis(11),
        },
    });
    e.settle()?;
    e.emit(Event::HistoryCleared {
        since: Millis(0),
        at: Millis(100),
    });
    e.writer.shutdown()?;

    let store = Store::open(dir.path())?;
    assert_eq!(store.load_history(&FakeClock::new(0))?.len(), 0);
    let hidden = store.load_curtain(&FakeClock::new(0))?;
    assert_eq!(hidden.curtain.rules(&host).len(), 1);
    assert_eq!(hidden.curtain.rules(&host)[0].selector, "#newsletter");
    Ok(())
}
