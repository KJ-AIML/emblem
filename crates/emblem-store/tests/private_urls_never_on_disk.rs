//! R4, end to end and through the public API only, as the engine will use it: real `Event`s go
//! through `BrowserState::apply` and `Persisted::from_event` into a `Writer` on a temporary
//! profile; then every byte under the profile folder is read and no private marker is in it.
//!
//! Two checks, because a file scan alone is not enough: the file reuses its pages, so a record
//! that was written and then replaced may leave no trace in it. So every record is also checked
//! for the forbidden strings at the door, before it is submitted (that covers every write), and
//! the scan at the end covers what the file ends up holding.

use std::collections::hash_map::RandomState;
use std::error::Error;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;
use std::time::{Duration, Instant};

use emblem_domain::{
    BrowserState, DownloadEntry, DownloadState, Event, Hold, IconKey, Life, Tab, TabOrigin,
};
use emblem_primitives::{DownloadId, Millis, SiteUrl, SurfaceId, TabId};
use emblem_store::{Persisted, Record, Store, Writer, WriterHandle, WriterStats};
use emblem_testkit::{FakeClock, png_1x1};

type Res<T> = Result<T, Box<dyn Error>>;

/// 128 random bits as 32 hex digits: a different marker on every run, so a marker found on disk
/// cannot be left over from somewhere else.
fn random_hex() -> String {
    let word = || RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", word(), word())
}

fn url(s: &str) -> Res<SiteUrl> {
    Ok(SiteUrl::parse(s)?)
}

/// What a record puts on disk, as text: the JSON of its value (credentials included, if there
/// were any) and its key.
fn on_disk_text(record: &Persisted<Record>) -> Res<String> {
    Ok(match record.get() {
        Record::Session(doc) => serde_json::to_string(doc)?,
        Record::Settings(settings) => serde_json::to_string(settings)?,
        Record::Visit { key, entry } => format!("{key} {}", serde_json::to_string(entry)?),
        Record::Icon {
            site,
            png,
            at,
            evicted,
        } => {
            let evicted: Vec<&str> = evicted.iter().map(emblem_domain::IconKey::as_str).collect();
            format!(
                "{} {} {} {evicted:?}",
                site.as_str(),
                serde_json::to_string(png)?,
                at.0
            )
        }
        Record::Download { id, entry, evicted } => {
            let evicted: Vec<u64> = evicted.iter().map(|id| id.0).collect();
            format!("{} {} {evicted:?}", id.0, serde_json::to_string(entry)?)
        }
        Record::Bookmarks(tree) => serde_json::to_string(tree)?,
        Record::CurtainHost { host, rules } => format!("{host} {}", serde_json::to_string(rules)?),
        Record::SiteZoom { host, level } => format!("{host} {}", serde_json::to_string(level)?),
        Record::SiteZoomsCleared => String::new(),
        Record::VisitRemoved { key } => key.clone(),
        Record::HistoryCleared { since } => since.0.to_string(),
        Record::Spaces(doc) => serde_json::to_string(doc)?,
        Record::Profiles(doc) => serde_json::to_string(doc)?,
        Record::VaultNever(doc) => serde_json::to_string(doc)?,
    })
}

/// What the engine does with every event: apply it, then ask for its record.
///
/// Each record is written before the next event is applied (a debounce of zero, and a wait for
/// the write), so every intermediate session reaches the file and none is lost to batching.
struct Engine {
    state: BrowserState,
    writer: WriterHandle,
    stats: WriterStats,
    submitted: u64,
    /// Strings that no record may contain: the private and the bench tabs' hosts, titles and
    /// passwords, and the normal tab's password.
    forbidden: Vec<String>,
    ticks: u64,
}

impl Engine {
    fn new(dir: &Path, forbidden: Vec<String>) -> Res<Engine> {
        let store = Store::open(dir)?;
        let writer = Writer::spawn(store, Duration::ZERO);
        let stats = writer.stats();
        Ok(Engine {
            state: BrowserState::default(),
            writer,
            stats,
            submitted: 0,
            forbidden,
            ticks: 0,
        })
    }

    fn emit(&mut self, event: Event) -> Res<()> {
        self.state.apply(&event);
        if let Some(record) = Persisted::from_event(&event, &self.state) {
            let text = on_disk_text(&record)?;
            for marker in &self.forbidden {
                assert!(!text.contains(marker.as_str()), "{marker} in {text}");
            }
            self.writer.submit(record);
            self.submitted += 1;
            let start = Instant::now();
            while self.stats.records() < self.submitted {
                assert!(
                    start.elapsed() < Duration::from_secs(20),
                    "the write never came"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(())
    }

    /// A normal event on the normal tab 1, so a session is written between the private ones.
    fn tick(&mut self) -> Res<()> {
        self.ticks += 1;
        let title = format!("tick {}", self.ticks);
        self.emit(Event::TabTitle {
            id: TabId(1),
            title,
        })
    }

    fn open(
        &mut self,
        id: u64,
        page: &str,
        title: &str,
        private: bool,
        origin: TabOrigin,
    ) -> Res<()> {
        let mut tab = Tab::new(TabId(id), Millis(0));
        tab.url = Some(url(page)?);
        tab.title = title.to_owned();
        tab.private = private;
        tab.origin = origin;
        self.emit(Event::TabOpened(tab))
    }

    fn visit(&mut self, tab: u64, page: &str, title: &str, at: u64) -> Res<()> {
        self.emit(Event::Visited {
            tab: TabId(tab),
            url: url(page)?,
            title: title.to_owned(),
            at: Millis(at),
        })
    }

    /// The events a tab goes through: navigation, title, selection, pin, move, life, hold, a
    /// visit and close. A normal tick follows each, so a session is written after each.
    fn live(&mut self, id: u64, page: &str, title: &str, at: u64) -> Res<()> {
        let tab = TabId(id);
        let events = [
            Event::TabNavigated {
                id: tab,
                url: url(page)?,
            },
            Event::TabTitle {
                id: tab,
                title: title.to_owned(),
            },
            Event::TabSelected {
                id: tab,
                at: Millis(at),
            },
            Event::TabPinned {
                id: tab,
                pinned: true,
            },
            Event::TabMoved { id: tab, to: 0 },
            Event::TabLife {
                id: tab,
                life: Life::Active,
                surface: Some(SurfaceId(id)),
            },
            Event::TabHold {
                id: tab,
                hold: Hold {
                    form_dirty: true,
                    ..Hold::default()
                },
            },
            Event::Visited {
                tab,
                url: url(page)?,
                title: title.to_owned(),
                at: Millis(at),
            },
            Event::VisitTitled {
                tab,
                url: url(page)?,
                title: title.to_owned(),
            },
            Event::TabLoading {
                id: tab,
                loading: true,
            },
            Event::TabClosed(tab),
        ];
        for event in events {
            self.emit(event)?;
            self.tick()?;
        }
        Ok(())
    }
}

/// Every file under `dir`, whole, with its path for the failure message.
fn all_files(dir: &Path) -> Res<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d)? {
            let path = entry?.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let bytes = fs::read(&path)?;
                out.push((path.display().to_string(), bytes));
            }
        }
    }
    Ok(out)
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

#[test]
fn private_urls_never_on_disk() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let id = random_hex();
    // What must never be on disk: a private tab's URL (with a password in it), its title, and
    // every page it navigates to or visits. A bench tab is as private as a private tab.
    let private_host = format!("private-marker-{id}.test");
    let private_url = format!("https://{private_host}/");
    let private_secret = format!("pw-{id}");
    let private_title = format!("Private title {id}");
    let bench_url = format!("https://bench-marker-{id}.test/");
    // What must be on disk (so the scan below can see this kind of data at all): a normal tab
    // and its history. A password in its URL is not on disk, though: a record never carries one.
    let normal_url = format!("https://normal-marker-{id}.test/");
    let normal_secret = format!("s3cret-{id}");
    let normal_with_login = format!("https://alice:{normal_secret}@normal-marker-{id}.test/inbox");

    let forbidden = vec![
        private_host.clone(),
        "private-marker".to_owned(),
        private_secret.clone(),
        private_title.clone(),
        format!("bench-marker-{id}"),
        normal_secret,
    ];
    let mut engine = Engine::new(dir.path(), forbidden.clone())?;

    // A mix: normal tab, private tab, normal tab, bench tab, private tab.
    engine.open(1, &normal_url, "Normal one", false, TabOrigin::User)?;
    engine.open(
        2,
        &format!("https://user:{private_secret}@{private_host}/login"),
        &private_title,
        true,
        TabOrigin::User,
    )?;
    assert!(engine.state.strip.get(TabId(2)).is_some());
    engine.open(3, "https://example.com/", "Example", false, TabOrigin::User)?;
    engine.open(4, &bench_url, "Bench", false, TabOrigin::Bench)?;
    engine.open(5, "about:blank", "", true, TabOrigin::User)?;
    engine.visit(1, &normal_with_login, "Inbox", 100)?;
    engine.visit(1, &normal_url, "Normal one", 110)?;
    engine.visit(2, &private_url, &private_title, 120)?;
    engine.visit(3, "https://example.com/", "Example", 130)?;
    engine.visit(4, &bench_url, "Bench", 140)?;
    // Each of the three gets its site's icon: only the normal one may reach the disk.
    for (tab, page) in [(1, &normal_url), (2, &private_url), (4, &bench_url)] {
        engine.emit(Event::IconStored {
            tab: TabId(tab),
            key: IconKey::of(&url(page)?).ok_or("no icon key")?,
            png: png_1x1().ok_or("no png")?,
            at: Millis(145),
        })?;
    }
    // Each of the three downloads a file, named after its site (the private one with the private
    // download marker): it starts, makes progress and finishes. Only the normal one's row may be
    // written (R4).
    for (tab, page, private) in [
        (1, &normal_url, false),
        (2, &private_url, true),
        (4, &bench_url, false),
    ] {
        let file = format!("{page}file.bin");
        let name = format!("{}-dl.bin", url(page)?.host_str().unwrap_or("x"));
        let download = DownloadId(tab);
        engine.emit(Event::DownloadStarted {
            tab: TabId(tab),
            id: download,
            entry: DownloadEntry {
                name: name.clone(),
                from: Some(url(&file)?),
                path: format!("/Downloads/{name}"),
                at: Millis(146),
                state: DownloadState::Running,
                done: 0,
                total: Some(10),
                private,
                no_pause: false,
                held: None,
            },
        })?;
        engine.emit(Event::DownloadProgress {
            id: download,
            done: 5,
            total: Some(10),
        })?;
        engine.emit(Event::DownloadChanged {
            id: download,
            state: DownloadState::Paused,
        })?;
        engine.emit(Event::DownloadChanged {
            id: download,
            state: DownloadState::Finished,
        })?;
        engine.tick()?;
    }
    // Each of the three hides something on its page, with its own marker in the selector and the
    // label: only the normal one's rule may be written (R4); the others stay in their tab.
    for (tab, page, marker) in [
        (1, &normal_url, format!("normal-marker-{id}")),
        (2, &private_url, format!("private-marker-{id}")),
        (4, &bench_url, format!("bench-marker-{id}")),
    ] {
        engine.emit(Event::HiddenAdded {
            tab: TabId(tab),
            host: emblem_domain::curtain::host_of(&url(page)?).ok_or("no host")?,
            rule: emblem_domain::curtain::HiddenRule {
                selector: format!("#{marker}"),
                label: format!("div {marker}"),
                at: Millis(147),
            },
        })?;
        engine.tick()?;
    }
    // Each of the three zooms its site: only the normal one's level is remembered, in memory and on
    // disk (R4), and actual size in the private tab does not take a row away either.
    for (tab, page) in [(1, &normal_url), (2, &private_url), (4, &bench_url)] {
        for permille in [1100, 1210] {
            engine.emit(Event::TabZoomed {
                id: TabId(tab),
                permille,
            })?;
            engine.emit(Event::SiteZoomed {
                tab: TabId(tab),
                host: url(page)?.host_str().ok_or("no host")?.to_owned(),
                permille,
                at: Millis(148),
            })?;
        }
        engine.tick()?;
    }
    engine.emit(Event::SiteZoomed {
        tab: TabId(2),
        host: format!("normal-marker-{id}.test"),
        permille: 1000,
        at: Millis(149),
    })?;
    assert_eq!(engine.state.zoom.site_count(), 1);
    assert_eq!(engine.state.curtain.host_count(), 1);
    assert_eq!(engine.state.curtain_tabs.len(), 2);
    // The private download left the list when it finished; the bench one stays in memory.
    assert!(!engine.state.downloads.entries.contains_key(&DownloadId(2)));
    assert!(engine.state.downloads.entries.contains_key(&DownloadId(4)));

    // The private and the bench tabs go on living: navigated, selected, pinned, moved, held and
    // closed. All of it is `Never`; the sessions written around it must not mention them.
    engine.live(2, &format!("{private_url}after"), &private_title, 150)?;
    engine.live(5, &format!("{private_url}five"), &private_title, 160)?;
    engine.live(4, &format!("{bench_url}after"), "Bench", 170)?;
    engine.emit(Event::TabSelected {
        id: TabId(1),
        at: Millis(180),
    })?;
    engine.emit(Event::TabTitle {
        id: TabId(1),
        title: "Normal one again".to_owned(),
    })?;

    // The state did see the private data (it is the store that must not): its history holds the
    // normal pages only, and the private tabs were open and are closed now.
    assert_eq!(engine.state.history.len(), 3);
    assert!(engine.state.strip.get(TabId(2)).is_none());

    // Each persisted event was a write of its own: plenty of them, none batched away.
    assert!(engine.submitted > 20, "{}", engine.submitted);
    assert_eq!(engine.stats.writes(), engine.submitted);
    engine.writer.shutdown()?;

    // The normal data is in the store...
    let store = Store::open(dir.path())?;
    let session = store
        .load_session(&FakeClock::new(0))?
        .ok_or("no session was stored")?;
    assert!(session.tabs.iter().any(|t| t.title == "Normal one again"));
    assert_eq!(session.tabs.len(), 2, "{session:?}");
    let history = store.load_history(&FakeClock::new(0))?;
    assert!(history.get(&url(&normal_url)?).is_some());
    assert!(history.get(&url("https://example.com/")?).is_some());
    assert_eq!(history.len(), 3, "{history:?}");
    let icons = store.load_icons(&FakeClock::new(0), &history)?;
    let sites: Vec<&str> = icons.keys().map(IconKey::as_str).collect();
    assert_eq!(sites, [format!("https://normal-marker-{id}.test:443")]);
    let downloads = store.load_downloads(&FakeClock::new(0))?;
    let names: Vec<&str> = downloads.values().map(|e| e.name.as_str()).collect();
    assert_eq!(names, [format!("normal-marker-{id}.test-dl.bin")]);
    let hidden = store.load_curtain(&FakeClock::new(0))?;
    let hosts: Vec<&str> = hidden.curtain.hosts().map(|(h, _)| h).collect();
    assert_eq!(hosts, [format!("normal-marker-{id}.test")]);
    let selectors: Vec<&str> = hidden
        .curtain
        .hosts()
        .flat_map(|(_, rules)| rules.iter().map(|r| r.selector.as_str()))
        .collect();
    assert_eq!(selectors, [format!("#normal-marker-{id}")]);
    let zoom = store.load_zoom()?;
    let zoomed: Vec<(&str, u16)> = zoom.sites().map(|(h, l)| (h, l.permille)).collect();
    assert_eq!(zoomed, [(&*format!("normal-marker-{id}.test"), 1210)]);
    drop(store);

    // ...and the files hold no byte of the private ones. Every file, the redb file included.
    let files = all_files(dir.path())?;
    let (_, redb_bytes) = files
        .iter()
        .find(|(path, _)| path.ends_with("emblem.redb"))
        .ok_or("no profile file")?;
    assert!(!redb_bytes.is_empty());
    // The scan can see this kind of data: the normal URL is there in the raw bytes.
    assert!(
        contains(redb_bytes, &normal_url),
        "the scan sees nothing at all"
    );
    for (path, bytes) in &files {
        for marker in &forbidden {
            assert!(!contains(bytes, marker), "{marker} found in {path}");
        }
    }
    Ok(())
}
