//! Profiles end to end below the window (P5, S3): the real engine, the app's own `AppHost` with its
//! two writers, real files in a temp folder, `AppWeb` over the testkit's fake page, and what
//! `Browser::settle` does with the owed profile work (`apply_profile_ops`).
//!
//! - **Routing:** a record goes to the file of its kind (`dest_of`): the settings and the list of
//!   profiles to the world's, everything else to the current profile's; a profile's history never
//!   lands in another's file nor in the world's (the world's file is Personal's, so the check is
//!   Personal's history against another profile's).
//! - **Lazy files:** another profile's file is opened when it is entered, one at a time; a profile
//!   that cannot be opened changes nothing.
//! - **A switch** (R1): the engine destroys the leaving profile's views, the host enters the target,
//!   the state is built from its file and the session restored: one view, the selected tab's.
//! - **Privacy** (R4): a private tab in each of two profiles leaves no byte of it in any file under
//!   the world's folder.
//! - **Delete:** the folder goes, the WebKit stores are named for erasing, Personal is back.
//!
//! Every folder is a temp dir (R9): no real profile is opened, no key is sent to any app.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use emblem_blueprint::Settings;
use emblem_domain::{
    BookmarkTree, BrowserState, Event, History, Profile as DomainProfile, SessionDoc, Space,
    Spaces, Tab,
};
use emblem_engine::{
    Call, Effect, Engine, EngineError, Host as _, INTERNAL_PAGE_REFUSED, Outcome, Registry,
    WebEvent, cmds,
};
use emblem_primitives::{Clock, Millis, ProfileId, SiteUrl, SpaceId, StoreKey, TabId};
use emblem_store::{Persisted, ProfilesDoc, Record, Store, StoreError};
use emblem_testkit::{FakeClock, FakeWeb};
use serde_json::{Value, json};

use crate::wiring::{
    AppHost, AppWeb, Dest, Launch, LaunchFacts, ProfileOp, ProfileReads, RecordKind, SwitchReport,
    dest_of, first_run, launch as boot, load_parts, load_profile_part, load_world_part,
    open_profile_in, profile_to_open, restore_params, spawn_writer, with_delete_answer,
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn pid(s: &str) -> ProfileId {
    ProfileId::parse(s).unwrap_or_else(|_| ProfileId::personal())
}

fn url(s: &str) -> SiteUrl {
    SiteUrl::parse(s).unwrap_or_else(|_| panic!("a test url: {s}"))
}

fn clock() -> Arc<dyn Clock + Send + Sync> {
    Arc::new(FakeClock::new(1_000))
}

// ---- records, made the way the engine makes them -----------------------------------------------

/// A state with one tab, to make records from events.
fn with_tab() -> BrowserState {
    let mut state = BrowserState::default();
    state.apply(&Event::TabOpened(Tab::new(TabId(1), Millis(0))));
    state
}

fn visit(state: &mut BrowserState, page: &str, at: u64) -> Persisted<Record> {
    let event = Event::Visited {
        tab: TabId(1),
        url: url(page),
        title: "Title".to_owned(),
        at: Millis(at),
    };
    state.apply(&event);
    Persisted::from_event(&event, state).expect("a normal tab's visit is written")
}

fn session(state: &mut BrowserState) -> Persisted<Record> {
    let event = Event::TabOpened(Tab::new(TabId(2), Millis(0)));
    state.apply(&event);
    Persisted::from_event(&event, state).expect("the session is written")
}

fn settings_record(state: &mut BrowserState) -> Persisted<Record> {
    let settings = Settings {
        sleep_after_ms: 4_242,
        ..Settings::default()
    };
    let event = Event::SettingsChanged(settings);
    state.apply(&event);
    Persisted::from_event(&event, state).expect("settings are written")
}

fn profiles_record(state: &mut BrowserState, id: &str, name: &str) -> Persisted<Record> {
    let event = Event::ProfileAdded {
        profile: DomainProfile {
            id: pid(id),
            name: name.to_owned(),
        },
    };
    state.apply(&event);
    Persisted::from_event(&event, state).expect("the list of profiles is written")
}

/// A world folder with its file made, and a host over its writer, as `main` makes one.
fn host_over(dir: &Path) -> AppHost {
    let store = Store::open(dir).expect("a world file");
    AppHost::new(spawn_writer(store), None, BTreeSet::new()).with_world_dir(dir.to_path_buf())
}

fn visited_urls(history: &History) -> Vec<String> {
    let mut urls: Vec<String> = history
        .entries
        .values()
        .map(|e| e.url.as_str().to_owned())
        .collect();
    urls.sort();
    urls
}

// ---- routing -----------------------------------------------------------------------------------

#[test]
fn each_kind_of_record_has_its_file() {
    use emblem_store::SpacesDoc;
    let mut state = with_tab();
    let visit = visit(&mut state, "https://a.test/", 1);
    let history_entry = match visit.get() {
        Record::Visit { entry, .. } => entry.clone(),
        other => panic!("{other:?}"),
    };
    let world = [
        Record::Settings(Settings::default()),
        Record::Profiles(ProfilesDoc {
            list: Vec::new(),
            current: ProfileId::personal(),
            next: 2,
        }),
    ];
    let profile = [
        Record::Session(SessionDoc {
            version: 1,
            tabs: Vec::new(),
            selected: None,
            ..SessionDoc::default()
        }),
        Record::Visit {
            key: "k".to_owned(),
            entry: history_entry,
        },
        Record::Download {
            id: emblem_primitives::DownloadId(1),
            entry: None,
            evicted: Vec::new(),
        },
        Record::Bookmarks(BookmarkTree::new()),
        Record::CurtainHost {
            host: "a.test".to_owned(),
            rules: Vec::new(),
        },
        Record::SiteZoom {
            host: "a.test".to_owned(),
            level: None,
        },
        Record::SiteZoomsCleared,
        Record::VisitRemoved {
            key: "k".to_owned(),
        },
        Record::HistoryCleared { since: Millis(0) },
        Record::Spaces(SpacesDoc {
            list: Vec::new(),
            current: SpaceId::FIRST,
            next: 2,
        }),
    ];
    for record in &world {
        assert_eq!(dest_of(record), Dest::World, "{record:?}");
    }
    for record in &profile {
        assert_eq!(dest_of(record), Dest::Profile, "{record:?}");
    }
    // The kinds a failed read protects include the two new ones.
    assert_eq!(RecordKind::of(&profile[9]), Some(RecordKind::Spaces));
    assert_eq!(RecordKind::of(&world[1]), Some(RecordKind::Profiles));
}

#[test]
fn a_history_record_of_profile_b_never_lands_in_a_or_the_world_file() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let clk = clock();
    let mut host = host_over(dir.path());
    let mut state = with_tab();
    // Personal first: a page, and the settings (the world's, whoever is current).
    host.persist(visit(&mut state, "https://personal.test/", 10));
    host.persist(settings_record(&mut state));
    // Into p2: its own page, a session, and the list of profiles, which is the world's.
    host.enter_profile(&pid("p2"), &clk)?;
    assert_eq!(host.current_profile(), &pid("p2"));
    host.persist(visit(&mut state, "https://b.test/", 20));
    host.persist(session(&mut state));
    host.persist(profiles_record(&mut state, "p2", "Work"));
    // Into p3, and back to Personal: a later page of Personal's.
    host.enter_profile(&pid("p3"), &clk)?;
    host.persist(visit(&mut state, "https://c.test/", 30));
    host.enter_profile(&ProfileId::personal(), &clk)?;
    host.persist(visit(&mut state, "https://personal-again.test/", 40));
    host.shutdown();

    let reader = FakeClock::new(0);
    let world = Store::open(dir.path())?;
    assert_eq!(
        visited_urls(&world.load_history(&reader)?),
        ["https://personal-again.test/", "https://personal.test/"]
    );
    assert_eq!(world.load_settings(&reader)?.sleep_after_ms, 4_242);
    assert_eq!(world.load_profiles(&reader)?.list().len(), 2);
    // Personal's file has no session of p2's.
    assert_eq!(world.load_session(&reader)?.map(|s| s.tabs.len()), None);
    drop(world);

    let p2 = Store::open_profile(dir.path(), &pid("p2"))?;
    assert_eq!(
        visited_urls(&p2.load_history(&reader)?),
        ["https://b.test/"]
    );
    assert_eq!(p2.load_session(&reader)?.map(|s| s.tabs.len()), Some(2));
    // Neither the settings nor the list of profiles went to a profile's file.
    assert_eq!(p2.load_settings(&reader)?, Settings::default());
    assert_eq!(p2.load_profiles(&reader)?.list().len(), 1);
    drop(p2);

    let p3 = Store::open_profile(dir.path(), &pid("p3"))?;
    assert_eq!(
        visited_urls(&p3.load_history(&reader)?),
        ["https://c.test/"]
    );
    Ok(())
}

#[test]
fn a_record_for_a_profile_with_no_file_open_is_dropped_never_sent_to_the_world_file() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let clk = clock();
    let mut host = host_over(dir.path());
    let mut state = with_tab();
    host.enter_profile(&pid("p2"), &clk)?;
    host.detach();
    host.persist(visit(&mut state, "https://lost.test/", 5));
    host.persist(settings_record(&mut state));
    host.shutdown();
    let reader = FakeClock::new(0);
    let world = Store::open(dir.path())?;
    assert!(world.load_history(&reader)?.entries.is_empty());
    assert_eq!(
        world.load_settings(&reader)?.sleep_after_ms,
        4_242,
        "the world's still is"
    );
    drop(world);
    let p2 = Store::open_profile(dir.path(), &pid("p2"))?;
    assert!(p2.load_history(&reader)?.entries.is_empty());
    Ok(())
}

// ---- opening, lazily and one at a time ---------------------------------------------------------

#[test]
fn another_profiles_file_is_opened_when_it_is_entered_and_only_one_is_open_at_a_time() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let clk = clock();
    let mut host = host_over(dir.path());
    assert!(
        !dir.path().join("Profiles").exists(),
        "nothing is opened ahead"
    );

    host.enter_profile(&pid("p2"), &clk)?;
    assert!(
        dir.path()
            .join("Profiles")
            .join("p2")
            .join("emblem.redb")
            .is_file()
    );
    assert_eq!(
        Store::open_profile(dir.path(), &pid("p2")).err(),
        Some(StoreError::Locked),
        "p2 is open"
    );
    // Entering p3 lets go of p2: its lock is free, and p3's is taken.
    host.enter_profile(&pid("p3"), &clk)?;
    drop(Store::open_profile(dir.path(), &pid("p2"))?);
    assert_eq!(
        Store::open_profile(dir.path(), &pid("p3")).err(),
        Some(StoreError::Locked)
    );
    // Back to Personal: p3's lock is free; the world's file stays locked for the whole run.
    host.enter_profile(&ProfileId::personal(), &clk)?;
    drop(Store::open_profile(dir.path(), &pid("p3"))?);
    assert_eq!(Store::open(dir.path()).err(), Some(StoreError::Locked));
    host.shutdown();
    drop(Store::open(dir.path())?);
    Ok(())
}

#[test]
fn entering_personal_again_reads_what_it_held_with_what_was_pending_written_first() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let clk = clock();
    let mut host = host_over(dir.path());
    let mut state = with_tab();
    // Records waiting in the writer's window (a second), never written before the switch.
    host.persist(visit(&mut state, "https://a.test/", 10));
    host.persist(session(&mut state));
    host.enter_profile(&pid("p2"), &clk)?;
    let back = host.enter_profile(&ProfileId::personal(), &clk)?;
    assert_eq!(visited_urls(&back.history), ["https://a.test/"]);
    assert_eq!(back.session.map(|s| s.tabs.len()), Some(2));
    assert_eq!(back.spaces, None, "no spaces row yet");
    host.shutdown();
    Ok(())
}

#[test]
fn a_profile_that_cannot_be_entered_changes_nothing() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let clk = clock();
    let mut host = host_over(dir.path());
    let mut state = with_tab();

    // p2's file is open somewhere else.
    let elsewhere = Store::open_profile(dir.path(), &pid("p2"))?;
    let refused = host.enter_profile(&pid("p2"), &clk);
    assert_eq!(refused.err(), Some(StoreError::Locked));
    assert_eq!(
        host.current_profile(),
        &ProfileId::personal(),
        "still in Personal"
    );
    host.persist(visit(&mut state, "https://still-personal.test/", 1));
    drop(elsewhere);

    // (A file from a newer Emblem is refused the same way, and left byte for byte as it was: the
    // store's own test, `profile_files.rs`, opens one.)
    host.persist(visit(&mut state, "https://also-personal.test/", 2));
    host.shutdown();
    let world = Store::open(dir.path())?;
    assert_eq!(
        visited_urls(&world.load_history(&FakeClock::new(0))?),
        [
            "https://also-personal.test/",
            "https://still-personal.test/"
        ]
    );
    Ok(())
}

// ---- the whole thing ---------------------------------------------------------------------------

/// One launch of the app over the world folder `dir`, as `main` wires it: the world opened
/// (`open_profile_in`), the state built the way a switch builds it, the engine over the real registry
/// with a fake page, the session restored. `ui` and `script` run a command and then what
/// `Browser::settle` does with the owed profile work.
struct Run {
    engine: Engine,
    web: AppWeb<FakeWeb>,
    host: AppHost,
    clock: Arc<dyn Clock + Send + Sync>,
    /// The reports of the switches so far.
    reports: Vec<SwitchReport>,
    /// What the launch said (a profile that could not be opened).
    fell_back: Option<(ProfileId, String)>,
    /// The command `main` runs after the restore for a new profile (`wiring::first_run`): the
    /// Welcome page. Kept, not run, so the other tests see the launch they always did;
    /// `Run::welcome` runs it as `main` does.
    first_run: Option<(&'static str, Value)>,
}

impl Run {
    /// One launch: the world opened (`open_profile_in`) and the state and host built by the one
    /// function `main` builds them with (`wiring::launch`), so a drift in how the app launches fails
    /// a test here.
    fn launch(dir: &Path) -> Res<Run> {
        let clock = clock();
        let profile =
            open_profile_in(dir.to_path_buf(), clock.as_ref()).map_err(|e| format!("{e:?}"))?;
        let fell_back = profile.fell_back.clone();
        let Launch {
            state,
            session,
            host,
        } = boot(
            profile,
            LaunchFacts {
                world_is_test: true,
                ..LaunchFacts::default()
            },
        );
        let mut run = Run {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock.clone()),
            web: AppWeb::new(FakeWeb::new()),
            host,
            clock,
            reports: Vec::new(),
            fell_back,
            first_run: None,
        };
        run.engine.execute(
            "session.restore",
            restore_params(session.as_ref()),
            Call::internal(),
            &mut run.web,
            &mut run.host,
        )?;
        run.first_run = first_run(run.engine.snapshot(), session.as_ref());
        run.check()?;
        Ok(run)
    }

    /// What `main` does after the restore: the first-run command, from the window (`Browser::ui`).
    /// The id of the tab it opened, if it ran.
    fn welcome(&mut self) -> Res<Option<TabId>> {
        let Some((id, params)) = self.first_run.take() else {
            return Ok(None);
        };
        let out = self.ui(id, params)?;
        Ok(Some(serde_json::from_value(out["id"].clone())?))
    }

    /// The state tells the truth about the views (R1) and nothing was refused for an internal page.
    fn check(&self) -> Result<(), EngineError> {
        // Every space's tabs: a page of a parked space may be alive (a tab that was shown when the
        // person left its space is a Background one until the sleeper takes it).
        let mut in_state: Vec<TabId> = self
            .engine
            .snapshot()
            .tabs_everywhere()
            .filter(|t| t.life.has_view())
            .map(|t| t.id)
            .collect();
        in_state.sort();
        let refused = self
            .engine
            .last_effect_errors()
            .iter()
            .any(|e| e.message.starts_with(INTERNAL_PAGE_REFUSED));
        if in_state != self.web.page.live() || refused {
            return Err(EngineError::new(
                emblem_primitives::ErrorCode::Internal,
                format!("state {in_state:?} vs web {:?}", self.web.page.live()),
            ));
        }
        Ok(())
    }

    /// What `Browser::settle` does with what the call left for the app, about profiles.
    fn settle(&mut self) -> Result<(), EngineError> {
        let owed = self.web.take_owed();
        if !owed.profile_ops.is_empty() {
            let reports = crate::wiring::apply_profile_ops(
                &mut self.engine,
                &mut self.web,
                &mut self.host,
                owed.profile_ops,
                &self.clock,
            );
            self.reports.extend(reports);
        }
        self.check()
    }

    fn call(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.settle()?;
        // What `Browser::run` does with the answer once the files are dealt with.
        let out = with_delete_answer(id, out, self.host.take_files_left());
        match out? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                emblem_primitives::ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.call(id, params, Call::ui())
    }

    fn script(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.call(id, params, Call::script())
    }

    fn open(&mut self, page: &str) -> Res<TabId> {
        let out = self.ui("tab.new", json!({ "url": page }))?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    /// Tab `tab` commits `page` and gets its title.
    fn visit(&mut self, tab: TabId, page: &str, title: &str) -> Res<()> {
        for e in [
            WebEvent::Committed {
                tab,
                url: url(page),
            },
            WebEvent::LoadFinished { tab },
            WebEvent::Title {
                tab,
                title: title.to_owned(),
            },
        ] {
            self.engine.on_web_event(e, &mut self.web, &mut self.host)?;
            self.settle()?;
        }
        Ok(())
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    fn urls(&self) -> Vec<String> {
        self.state()
            .strip
            .tabs
            .iter()
            .filter_map(|t| t.url.as_ref().map(|u| u.as_str().to_owned()))
            .collect()
    }

    fn history(&self) -> Vec<String> {
        visited_urls(&self.state().history)
    }

    fn current(&self) -> ProfileId {
        self.state().profiles.current().clone()
    }

    /// Writes what is pending and lets go of every file.
    fn finish(mut self) {
        self.host.shutdown();
    }
}

fn turn_spaces_on(run: &mut Run) -> Res<()> {
    run.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": true }),
    )?;
    Ok(())
}

/// Every regular file under `dir`, recursively (nothing is changed).
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(next) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                todo.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The first-run Welcome page (Review Focus 1 to 3): a new world shows it once, in a normal tab (the
/// blank one the restore left: the window has that one tab), and sets the marker as it opens, so the next launch (or one after a crash) does not show it again.
#[test]
fn a_new_profile_gets_welcome_once_and_a_relaunch_does_not() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    let id = run
        .welcome()?
        .ok_or("a new profile was not shown Welcome")?;
    let tab = run
        .state()
        .strip
        .tabs
        .iter()
        .find(|t| t.id == id)
        .ok_or("no Welcome tab")?;
    assert_eq!(
        tab.url.as_ref().map(SiteUrl::as_str),
        Some("emblem://welcome")
    );
    assert!(!tab.private);
    assert_eq!(run.state().strip.selected, Some(id));
    assert!(run.state().settings.welcome_shown);
    // QA: Welcome took the blank tab the restore left; no empty tab sits beside it.
    assert_eq!(run.state().strip.tabs.len(), 1, "{:?}", run.urls());
    // A crash right after: the marker was written when the page opened.
    run.finish();
    let mut run = Run::launch(dir.path())?;
    assert!(run.state().settings.welcome_shown);
    assert_eq!(run.welcome()?, None);
    // Nor is the page itself restored.
    assert!(!run.urls().iter().any(|u| u == "emblem://welcome"));
    run.finish();
    Ok(())
}

/// A crash: what is on disk under `dir` now, while the run still holds its files, copied to a new
/// world folder. Nothing is flushed and no writer stops (a dropped `WriterHandle` writes what waits,
/// so a drop is a clean end, not a crash): what a writer still holds in its window is lost, as it
/// would be if the process died here. The copy is a new file, so it opens without the run's lock.
///
/// Copies `emblem.redb` while `Store` still holds it open, which relies on POSIX advisory locking
/// (Windows `LockFileEx` is mandatory and refuses `std::fs::copy` with `ERROR_LOCK_VIOLATION`).
#[cfg(unix)]
fn crash_copy(dir: &Path) -> Res<tempfile::TempDir> {
    let copy = tempfile::tempdir()?;
    for file in files_under(dir) {
        let to = copy.path().join(file.strip_prefix(dir)?);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&file, &to)?;
    }
    Ok(copy)
}

/// Review Focus 3: a crash right after the first-run Welcome opens does not show it again. The
/// marker is written to the file as the page opens, not when the writer's window (1 s) closes.
#[test]
#[cfg(unix)]
fn a_crash_right_after_welcome_opens_does_not_show_it_again() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    run.welcome()?
        .ok_or("a new profile was not shown Welcome")?;
    // The process dies now: no shutdown, no flush.
    let crashed = crash_copy(dir.path())?;
    let mut again = Run::launch(crashed.path())?;
    assert!(again.state().settings.welcome_shown, "the marker was lost");
    assert_eq!(again.welcome()?, None, "Welcome was shown a second time");
    again.finish();
    run.finish();
    Ok(())
}

/// Cross-platform check of Review Focus 3 (runs on Windows too, where mandatory `LockFileEx`
/// prevents `crash_copy` from copying an open `emblem.redb`): opening Welcome for the first time
/// commits a write transaction to the world's store immediately — before the 1 s debounce window
/// closes — so a crash right after never shows Welcome a second time.
#[test]
fn a_welcome_marker_is_committed_before_the_debounce_window_closes() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    let before = run.host.world_write_count();
    run.welcome()?
        .ok_or("a new profile was not shown Welcome")?;
    assert!(
        run.host.world_write_count() > before,
        "Welcome marker must commit immediately without waiting for the debounce window"
    );
    assert!(run.state().settings.welcome_shown);
    run.finish();
    let mut again = Run::launch(dir.path())?;
    assert!(again.state().settings.welcome_shown);
    assert_eq!(again.welcome()?, None, "Welcome was shown a second time");
    again.finish();
    Ok(())
}

/// Review Focus 1: a profile that has only history, or only bookmarks (no stored session), is not
/// new and is not shown Welcome.
#[test]
fn a_profile_with_only_history_or_only_bookmarks_is_not_shown_welcome() -> Res<()> {
    let mut state = with_tab();
    let history_only = visit(&mut state, "https://a.example/", 5);
    let mut tree = BookmarkTree::new();
    tree.add(BookmarkTree::ROOT, "A", &url("https://a.example/"))?;
    let event = Event::BookmarksChanged(Box::new(tree));
    state.apply(&event);
    let bookmarks_only = Persisted::from_event(&event, &state).ok_or("no bookmarks record")?;
    for (what, record) in [("history", history_only), ("bookmarks", bookmarks_only)] {
        let dir = tempfile::tempdir()?;
        let writer = spawn_writer(Store::open(dir.path())?);
        writer.submit(record);
        writer.shutdown()?;
        let mut run = Run::launch(dir.path())?;
        assert!(
            run.urls().is_empty(),
            "{what}: a session was stored: {:?}",
            run.urls()
        );
        assert!(!run.state().settings.welcome_shown, "{what}");
        assert_eq!(run.welcome()?, None, "{what}: shown Welcome");
        run.finish();
    }
    Ok(())
}

/// Review Focus 4: Skip (and Esc, which is Skip: `welcome::on_key`) after choices were made on
/// screen 2 runs none of them, closes the page's tab and lands on a blank tab.
#[test]
fn skip_runs_no_choice_and_closes_the_welcome_tab() -> Res<()> {
    use crate::ui::pages::welcome::{self, WelcomeModel};
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    let tab = run.welcome()?.ok_or("no Welcome")?;
    let before = run.state().settings.clone();
    let accent = run.state().spaces.current_space().accent;
    let mut model = WelcomeModel::new(&before, accent);
    model.next();
    model.set_tabs(emblem_blueprint::TabsPosition::Top);
    model.set_spaces(true);
    model.set_accent(3);
    assert_eq!(
        welcome::on_key(&model, None, welcome::Key::Escape),
        welcome::Act::Skip
    );
    let commands = welcome::skip_commands(&model, tab);
    assert!(
        !commands
            .iter()
            .any(|(id, _)| id == "settings.set" || id == "space.setAccent"),
        "{commands:?}"
    );
    for (id, params) in commands {
        run.ui(&id, params)?;
    }
    if welcome::needs_new_tab(&run.state().strip) {
        run.ui("tab.new", json!({}))?;
    }
    assert_eq!(run.state().settings, before, "a setting changed");
    assert_eq!(run.state().spaces.current_space().accent, accent);
    assert!(!run.state().strip.tabs.iter().any(|t| t.id == tab));
    assert!(!run.urls().iter().any(|u| u == "emblem://welcome"));
    let selected = run.state().strip.selected_tab().ok_or("nothing selected")?;
    assert!(crate::ui::pages::newtab::shows(selected));
    run.finish();
    Ok(())
}

/// Review Focus 5, through the engine: Spaces on with no swatch picked applies Blue; Spaces off runs
/// neither `flags.spaces` nor `space.setAccent` and leaves both as they were.
#[test]
fn the_finish_commands_set_blue_with_spaces_on_and_nothing_with_them_off() -> Res<()> {
    use crate::ui::pages::welcome::{FIRST_ACCENT, WelcomeModel};
    for spaces in [true, false] {
        let dir = tempfile::tempdir()?;
        let mut run = Run::launch(dir.path())?;
        run.welcome()?;
        let mut model = WelcomeModel::new(&run.state().settings, 0);
        model.next();
        model.set_spaces(spaces);
        let step = model.next();
        let ids: Vec<&str> = step.run.iter().map(|(id, _)| id.as_str()).collect();
        if !spaces {
            assert_eq!(ids, ["settings.set"], "{:?}", step.run);
        }
        for (id, params) in step.run {
            run.ui(&id, params)?;
        }
        let state = run.state();
        assert_eq!(state.settings.flags.spaces, spaces);
        let want = if spaces { FIRST_ACCENT } else { 0 };
        assert_eq!(state.spaces.current_space().accent, want, "spaces {spaces}");
        assert_eq!(emblem_domain::spaces::SPACE_ACCENT_NAMES[6], "Blue");
        run.finish();
    }
    Ok(())
}

/// The Welcome page says how many bookmarks an import made: the links, not the folders that
/// `bookmark.import`'s `added` counts with them.
#[test]
fn the_welcome_import_counts_bookmarks_not_folders() -> Res<()> {
    use crate::ui::pages::welcome::{copy, imported_links};
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    let html = concat!(
        "<DL><DT><H3>Reading</H3><DL>",
        "<DT><A HREF=\"https://a.example/\">A</A>",
        "<DT><H3>Deeper</H3><DL><DT><A HREF=\"https://b.example/\">B</A></DL>",
        "<DT><A HREF=\"javascript:alert(1)\">left out</A>",
        "</DL></DL>"
    );
    let answer = run.ui(
        "bookmark.import",
        crate::ui::pages::bookmarks::import_params(html),
    )?;
    // Two folders and two links made; the page says two bookmarks.
    assert_eq!(answer["added"], json!(4));
    let count = imported_links(&answer, &run.state().bookmarks);
    assert_eq!(count, Some(2));
    assert_eq!(copy::imported(2), "Imported 2 bookmarks");
    // One link alone: "Imported 1 bookmark".
    let one = run.ui(
        "bookmark.import",
        crate::ui::pages::bookmarks::import_params(
            "<DL><DT><A HREF=\"https://c.example/\">C</A></DL>",
        ),
    )?;
    let count = imported_links(&one, &run.state().bookmarks).ok_or("no count")?;
    assert_eq!(copy::imported(count), "Imported 1 bookmark");
    // An answer with no folder in it gives no count.
    assert_eq!(
        imported_links(&json!({ "added": 3 }), &run.state().bookmarks),
        None
    );
    run.finish();
    Ok(())
}

/// Review Focus 1: a profile with data from before the Welcome page (no marker) is not shown it.
#[test]
fn an_upgraded_profile_with_history_is_not_shown_welcome() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    let a = run.open("https://a.example/")?;
    run.visit(a, "https://a.example/", "A")?;
    run.finish();
    let mut run = Run::launch(dir.path())?;
    assert!(!run.state().settings.welcome_shown);
    assert_eq!(run.welcome()?, None);
    run.finish();
    Ok(())
}

#[test]
fn create_a_profile_switch_add_history_switch_back_and_read_the_right_rows_from_each_file()
-> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;
    let a = run.open("https://a.example/")?;
    run.visit(a, "https://a.example/page", "A page")?;
    let b = run.open("https://b.example/")?;
    run.visit(b, "https://b.example/", "B")?;
    run.ui("tab.select", json!({ "id": a.0 }))?;
    let personal_urls = run.urls();
    assert_eq!(run.history().len(), 2);

    // A new profile: entered with one blank tab and no view (a blank tab has none until its first
    // page: P6); its file is made now.
    let made = run.ui("profile.new", json!({ "name": "Work" }))?;
    assert_eq!(made["id"], json!("p2"));
    assert_eq!(run.current(), pid("p2"));
    assert_eq!(run.host.current_profile(), &pid("p2"));
    assert!(dir.path().join("Profiles/p2/emblem.redb").is_file());
    assert_eq!(run.state().strip.tabs.len(), 1);
    assert_eq!(run.web.page.live().len(), 0, "R1: a blank tab has no view");
    assert!(run.history().is_empty());
    assert_eq!(run.state().spaces.current_space().name, "Work");
    let blank = run.state().strip.tabs[0].id;
    // Its first page makes the view.
    run.ui("tab.navigate", json!({ "url": "https://work.example/" }))?;
    assert_eq!(run.web.page.live().len(), 1, "R1: one view, for the page");
    run.visit(blank, "https://work.example/", "Work")?;
    let second = run.open("https://work.example/two")?;
    run.visit(second, "https://work.example/two", "Two")?;
    assert_eq!(
        run.history(),
        ["https://work.example/", "https://work.example/two"]
    );

    // Back to Personal: its tabs and history, the selected tab with the one view.
    run.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert_eq!(run.current(), ProfileId::personal());
    assert_eq!(run.host.current_profile(), &ProfileId::personal());
    assert_eq!(run.urls(), personal_urls);
    assert_eq!(
        run.history(),
        ["https://a.example/page", "https://b.example/"]
    );
    assert_eq!(
        run.web.page.live().len(),
        1,
        "R1: one view after the switch back"
    );
    assert_eq!(run.state().spaces.current_space().name, "Personal");
    // And into Work again: what it had.
    run.ui("profile.switch", json!({ "profile": "p2" }))?;
    assert_eq!(
        run.urls(),
        ["https://work.example/", "https://work.example/two"]
    );
    assert_eq!(
        run.history(),
        ["https://work.example/", "https://work.example/two"]
    );
    assert_eq!(run.web.page.live().len(), 1);
    assert_eq!(run.reports.len(), 3);
    assert!(run.reports.iter().all(|r| r.failed.is_none()));
    run.finish();

    // Reopened with no process in between: every file holds its own rows.
    let reader = FakeClock::new(0);
    let world = Store::open_profile(dir.path(), &ProfileId::personal())?;
    assert_eq!(
        visited_urls(&world.load_history(&reader)?),
        ["https://a.example/page", "https://b.example/"]
    );
    let session = world.load_session(&reader)?.ok_or("Personal's session")?;
    let tabs: Vec<&str> = session
        .tabs
        .iter()
        .filter_map(|t| t.url.as_ref().map(SiteUrl::as_str))
        .collect();
    assert_eq!(tabs, ["https://a.example/page", "https://b.example/"]);
    let registry = world.load_profiles(&reader)?;
    assert_eq!(registry.list().len(), 2);
    assert_eq!(
        registry.current(),
        &pid("p2"),
        "the last profile entered is current"
    );
    assert!(world.load_settings(&reader)?.flags.spaces);
    drop(world);
    let work = Store::open_profile(dir.path(), &pid("p2"))?;
    assert_eq!(
        visited_urls(&work.load_history(&reader)?),
        ["https://work.example/", "https://work.example/two"]
    );
    let session = work.load_session(&reader)?.ok_or("Work's session")?;
    assert_eq!(session.tabs.len(), 2);
    assert!(work.load_session(&reader)?.is_some());
    assert_eq!(
        work.load_settings(&reader)?,
        Settings::default(),
        "no settings in a profile's file"
    );
    Ok(())
}

// Reads `emblem.redb` while `Store` still holds it open, which relies on POSIX advisory locking
// (Windows `LockFileEx` is mandatory and refuses `std::fs::read` with ERROR_LOCK_VIOLATION).
#[test]
#[cfg(unix)]
fn another_profiles_activity_leaves_personals_file_untouched() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;
    let a = run.open("https://a.example/")?;
    run.visit(a, "https://a.example/page", "A")?;
    run.ui("profile.new", json!({ "name": "Work" }))?;
    // Let Personal's file be written, then note it as it is.
    run.ui("profile.switch", json!({ "profile": "personal" }))?;
    run.ui("profile.switch", json!({ "profile": "p2" }))?;
    std::thread::sleep(std::time::Duration::from_millis(1_300));
    let world_file = dir.path().join("emblem.redb");
    let before = std::fs::read(&world_file)?;
    // A lot of activity in Work, none of it for the world's file.
    let t = run.state().strip.tabs[0].id;
    for n in 0..20 {
        run.visit(t, &format!("https://work.example/{n}"), "W")?;
        run.open(&format!("https://work.example/tab{n}"))?;
    }
    std::thread::sleep(std::time::Duration::from_millis(1_300));
    assert_eq!(
        std::fs::read(&world_file)?,
        before,
        "the world's file did not change while Work was current"
    );
    run.finish();
    Ok(())
}

#[test]
fn a_private_tab_in_each_of_two_profiles_leaves_no_byte_of_it_in_any_file() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;
    let a = run.open("https://a.example/")?;
    run.visit(a, "https://a.example/page", "A")?;
    let one = {
        let out = run.ui(
            "tab.new",
            json!({ "url": "https://secret-one.example/path?q=hunter2", "private": true }),
        )?;
        serde_json::from_value::<TabId>(out["id"].clone())?
    };
    run.visit(one, "https://secret-one.example/more", "Secret one title")?;
    // A switch is refused while it is open: closed first.
    assert!(run.ui("profile.new", json!({ "name": "Work" })).is_err());
    run.ui("tab.close", json!({ "id": one.0 }))?;
    run.ui("profile.new", json!({ "name": "Work" }))?;
    let two = {
        let out = run.ui(
            "tab.new",
            json!({ "url": "https://secret-two.example/path", "private": true }),
        )?;
        serde_json::from_value::<TabId>(out["id"].clone())?
    };
    run.visit(two, "https://secret-two.example/more", "Secret two title")?;
    // The private tab is still open when everything is flushed.
    run.finish();

    let files = files_under(dir.path());
    assert!(
        files
            .iter()
            .filter(|f| f.extension().is_some_and(|e| e == "redb"))
            .count()
            >= 2
    );
    for file in &files {
        let bytes = std::fs::read(file)?;
        for needle in [
            "secret-one",
            "secret-two",
            "hunter2",
            "Secret one",
            "Secret two",
        ] {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle.as_bytes()),
                "{needle} is in {}",
                file.display()
            );
        }
    }
    // And the normal page is there, so the scan could have found something.
    let world = Store::open(dir.path())?;
    assert!(!world.load_history(&FakeClock::new(0))?.entries.is_empty());
    Ok(())
}

#[test]
fn a_switch_to_a_profile_that_cannot_be_opened_goes_back_to_where_the_person_was() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;
    let a = run.open("https://a.example/")?;
    run.visit(a, "https://a.example/page", "A")?;
    // The file the new profile will get is open in another Emblem.
    let elsewhere = Store::open_profile(dir.path(), &pid("p2"))?;

    run.ui("profile.new", json!({ "name": "Work" }))?;

    // The browser is in Personal again, with its tabs and one view; the registry says so.
    assert_eq!(run.current(), ProfileId::personal());
    assert_eq!(run.host.current_profile(), &ProfileId::personal());
    assert!(run.urls().contains(&"https://a.example/page".to_owned()));
    assert_eq!(run.web.page.live().len(), 1);
    let report = run.reports.last().ok_or("no report")?;
    assert_eq!(
        report.failed.as_ref().map(|(id, _)| id.clone()),
        Some(pid("p2"))
    );
    // The profile was made (the list has it); only entering it failed.
    assert_eq!(run.state().profiles.list().len(), 2);
    // What Personal does next is written to Personal's file.
    run.visit(
        run.state().strip.selected.ok_or("nothing selected")?,
        "https://after.example/",
        "After",
    )?;
    run.finish();
    drop(elsewhere);

    let reader = FakeClock::new(0);
    let world = Store::open(dir.path())?;
    assert_eq!(
        world.load_profiles(&reader)?.current(),
        &ProfileId::personal()
    );
    assert_eq!(world.load_profiles(&reader)?.list().len(), 2);
    assert!(
        visited_urls(&world.load_history(&reader)?).contains(&"https://after.example/".to_owned())
    );
    Ok(())
}

#[test]
fn relaunching_opens_the_profile_that_was_current_and_only_with_the_flag_on() -> Res<()> {
    let dir = tempfile::tempdir()?;
    {
        let mut run = Run::launch(dir.path())?;
        turn_spaces_on(&mut run)?;
        let a = run.open("https://a.example/")?;
        run.visit(a, "https://a.example/page", "A")?;
        run.ui("profile.new", json!({ "name": "Work" }))?;
        let t = run.state().strip.tabs[0].id;
        run.visit(t, "https://work.example/", "Work")?;
        run.finish();
    }
    // The next launch is in Work: its file open, its tabs, its history.
    {
        let run = Run::launch(dir.path())?;
        assert!(run.fell_back.is_none());
        assert_eq!(run.current(), pid("p2"));
        assert_eq!(run.host.current_profile(), &pid("p2"));
        assert_eq!(run.urls(), ["https://work.example/"]);
        assert_eq!(run.history(), ["https://work.example/"]);
        assert_eq!(run.web.page.live().len(), 1);
        assert_eq!(run.state().spaces.current_space().name, "Work");
        // Its file is the one that is open, Personal's is the world's.
        assert_eq!(
            Store::open_profile(dir.path(), &pid("p2")).err(),
            Some(StoreError::Locked)
        );
        let mut run = run;
        // The flag is turned off while in Work (a Settings change, the world's): the window goes
        // back to Personal at once, the way a switch does (the profile commands are dark with the
        // flag off, so there would be no way back), and Work's file is let go of.
        run.ui(
            "settings.set",
            json!({ "key": "flags.spaces", "value": false }),
        )?;
        assert_eq!(run.current(), ProfileId::personal());
        assert_eq!(run.host.current_profile(), &ProfileId::personal());
        assert!(run.urls().contains(&"https://a.example/page".to_owned()));
        assert!(!run.history().iter().any(|u| u.contains("work.example")));
        drop(Store::open_profile(dir.path(), &pid("p2"))?);
        run.finish();
    }
    // With the flag off the browser is as it was before profiles: Personal, whatever the list says.
    {
        let run = Run::launch(dir.path())?;
        assert!(run.fell_back.is_none());
        assert_eq!(run.current(), ProfileId::personal());
        assert_eq!(run.host.current_profile(), &ProfileId::personal());
        assert!(run.urls().contains(&"https://a.example/page".to_owned()));
        assert!(!run.history().iter().any(|u| u.contains("work.example")));
        // Work's file is not open (it is opened when entered).
        drop(Store::open_profile(dir.path(), &pid("p2"))?);
        run.finish();
    }
    // The list says Personal is the one now (where the person was left), and Work is still in it:
    // turning the flag back on moves nothing, and Work is one switch away.
    let reader = FakeClock::new(0);
    {
        let world = Store::open(dir.path())?;
        let registry = world.load_profiles(&reader)?;
        assert_eq!(registry.current(), &ProfileId::personal());
        assert!(registry.get(&pid("p2")).is_some());
    }
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;
    assert_eq!(
        run.current(),
        ProfileId::personal(),
        "on again: nothing moves"
    );
    run.finish();
    let run = Run::launch(dir.path())?;
    assert_eq!(run.current(), ProfileId::personal());
    run.finish();
    Ok(())
}

#[test]
fn a_launch_into_a_profile_that_cannot_be_opened_stays_in_personal_and_says_which() -> Res<()> {
    let dir = tempfile::tempdir()?;
    {
        let mut run = Run::launch(dir.path())?;
        turn_spaces_on(&mut run)?;
        let a = run.open("https://a.example/")?;
        run.visit(a, "https://a.example/page", "A")?;
        run.ui("profile.new", json!({ "name": "Work" }))?;
        run.finish();
    }
    // Work's file is open in another Emblem (or damaged, or newer: the same path).
    let elsewhere = Store::open_profile(dir.path(), &pid("p2"))?;
    let run = Run::launch(dir.path())?;
    assert_eq!(
        run.fell_back.as_ref().map(|(id, _)| id.clone()),
        Some(pid("p2"))
    );
    assert_eq!(run.current(), ProfileId::personal());
    assert!(run.urls().contains(&"https://a.example/page".to_owned()));
    run.finish();
    drop(elsewhere);
    // The list was not changed by it: the next launch tries Work again.
    let world = Store::open(dir.path())?;
    assert_eq!(
        world.load_profiles(&FakeClock::new(0))?.current(),
        &pid("p2")
    );
    Ok(())
}

#[test]
fn deleting_the_current_profile_enters_personal_removes_its_folder_and_names_its_stores() -> Res<()>
{
    let dir = tempfile::tempdir()?;
    // Work's file already holds two spaces, the second signed out of everything.
    {
        let store = Store::open_profile(dir.path(), &pid("p2"))?;
        let state = BrowserState {
            spaces: Spaces::from_parts(
                vec![
                    Space {
                        id: SpaceId::FIRST,
                        name: "Work".to_owned(),
                        icon: "🏠".to_owned(),
                        shares_sign_ins: true,
                        agent: false,
                        accent: 0,
                        new_tab: None,
                    },
                    Space {
                        id: SpaceId::from_raw(2),
                        name: "Clients".to_owned(),
                        icon: "💼".to_owned(),
                        shares_sign_ins: false,
                        agent: false,
                        accent: 0,
                        new_tab: None,
                    },
                ],
                SpaceId::FIRST,
            ),
            ..BrowserState::default()
        };
        let event = Event::SpaceRenamed {
            space: SpaceId::FIRST,
            name: "Work".to_owned(),
        };
        let record = Persisted::from_event(&event, &state).ok_or("a space event is written")?;
        store.write(|tx| tx.put(&record))?;
    }
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;
    let a = run.open("https://a.example/")?;
    run.visit(a, "https://a.example/page", "A")?;
    run.ui("profile.new", json!({ "name": "Work" }))?;
    assert_eq!(run.current(), pid("p2"));
    assert_eq!(
        run.state().spaces.list().len(),
        2,
        "Work's stored spaces came with it"
    );
    let from = run.web.page.applied.len();

    let out = run.ui("profile.delete", json!({}))?;

    assert_eq!(out["id"], json!("p2"));
    assert_eq!(run.current(), ProfileId::personal());
    assert_eq!(run.state().profiles.list().len(), 1);
    assert!(
        !dir.path().join("Profiles/p2").exists(),
        "the folder is gone"
    );
    assert!(dir.path().join("emblem.redb").is_file());
    // Personal's tabs are back with one view.
    assert!(run.urls().contains(&"https://a.example/page".to_owned()));
    assert_eq!(run.web.page.live().len(), 1);
    // The stores named for erasing: the profile's, and the signed-out space's. Never the world's.
    let erased: Vec<StoreKey> = run.web.page.applied[from..]
        .iter()
        .filter_map(|e| match e {
            Effect::EraseStore { key } => Some(key.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        erased,
        [
            StoreKey::Profile(pid("p2")),
            StoreKey::Space(pid("p2"), SpaceId::from_raw(2))
        ]
    );
    assert!(!erased.contains(&StoreKey::World));
    run.finish();
    let world = Store::open(dir.path())?;
    let registry = world.load_profiles(&FakeClock::new(0))?;
    assert_eq!(registry.list().len(), 1);
    assert_eq!(registry.current(), &ProfileId::personal());
    Ok(())
}

#[test]
fn deleting_another_profile_while_in_personal_leaves_the_session_alone() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;
    let a = run.open("https://a.example/")?;
    run.visit(a, "https://a.example/page", "A")?;
    run.ui("profile.new", json!({ "name": "Work" }))?;
    run.ui("profile.switch", json!({ "profile": "personal" }))?;
    let live = run.web.page.live();
    let tabs = run.urls();
    run.ui("profile.delete", json!({ "profile": "p2" }))?;
    assert_eq!(run.web.page.live(), live, "no view touched");
    assert_eq!(run.urls(), tabs);
    assert!(!dir.path().join("Profiles/p2").exists());
    assert_eq!(run.host.current_profile(), &ProfileId::personal());
    run.finish();
    Ok(())
}

#[test]
fn the_hidden_items_of_the_leaving_profile_are_taken_off_the_pages() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;
    let a = run.open("https://news.example/front")?;
    run.visit(a, "https://news.example/front", "News")?;
    run.script(
        "curtain.hideForTest",
        json!({ "id": a.0, "selector": "#newsletter", "label": "div Sign up" }),
    )?;
    assert_eq!(run.state().curtain.hosts().count(), 1);

    let from = run.web.page.applied.len();
    run.ui("profile.new", json!({ "name": "Work" }))?;
    // The new profile hides nothing, and the page side was told to drop Personal's sheet.
    assert_eq!(run.state().curtain.hosts().count(), 0);
    let cleared = run.web.page.applied[from..].iter().any(|e| {
        matches!(e, Effect::SetHidden { tab: None, host, css } if host == "news.example" && css.is_empty())
    });
    assert!(cleared, "{:?}", &run.web.page.applied[from..]);

    // Back in Personal the sheet is sent again (`curtain.sync`).
    let from = run.web.page.applied.len();
    run.ui("profile.switch", json!({ "profile": "personal" }))?;
    let sent = run.web.page.applied[from..].iter().any(|e| {
        matches!(e, Effect::SetHidden { tab: None, host, css } if host == "news.example" && !css.is_empty())
    });
    assert!(sent, "{:?}", &run.web.page.applied[from..]);
    run.finish();
    Ok(())
}

// ---- reading a world's file --------------------------------------------------------------------

/// Every read goes through, except the list of profiles, which fails as a disk error would.
struct FailingProfiles<'a>(&'a Store);

impl ProfileReads for FailingProfiles<'_> {
    fn load_settings(&self, clock: &dyn Clock) -> Result<Settings, StoreError> {
        self.0.load_settings(clock)
    }
    fn load_session(&self, clock: &dyn Clock) -> Result<Option<SessionDoc>, StoreError> {
        self.0.load_session(clock)
    }
    fn load_history(&self, clock: &dyn Clock) -> Result<History, StoreError> {
        self.0.load_history(clock)
    }
    fn load_icons(
        &self,
        clock: &dyn Clock,
        history: &History,
    ) -> Result<Vec<(emblem_domain::IconKey, emblem_domain::Png)>, StoreError> {
        self.0.load_icons_ranked(clock, history)
    }
    fn load_downloads(
        &self,
        clock: &dyn Clock,
    ) -> Result<
        std::collections::BTreeMap<emblem_primitives::DownloadId, emblem_domain::DownloadEntry>,
        StoreError,
    > {
        self.0.load_downloads(clock)
    }
    fn load_bookmarks(&self, clock: &dyn Clock) -> Result<emblem_store::BookmarksLoad, StoreError> {
        self.0.load_bookmarks_report(clock)
    }
    fn load_curtain(&self, clock: &dyn Clock) -> Result<emblem_store::CurtainLoad, StoreError> {
        self.0.load_curtain(clock)
    }
    fn load_spaces(&self, _: &dyn Clock) -> Result<Option<Spaces>, StoreError> {
        Err(StoreError::Io("injected read failure".to_owned()))
    }
    fn load_profiles(&self, _: &dyn Clock) -> Result<emblem_domain::Profiles, StoreError> {
        Err(StoreError::Io("injected read failure".to_owned()))
    }
}

#[test]
fn a_list_of_profiles_or_spaces_that_could_not_be_read_is_never_overwritten() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let clk = FakeClock::new(0);
    let store = Store::open(dir.path())?;
    let world = load_world_part(&FailingProfiles(&store), &clk);
    assert_eq!(world.read_only, BTreeSet::from([RecordKind::Profiles]));
    let part = load_profile_part(&FailingProfiles(&store), &clk);
    assert_eq!(part.read_only, BTreeSet::from([RecordKind::Spaces]));
    let all = load_parts(&FailingProfiles(&store), &clk);
    assert_eq!(
        all.read_only,
        BTreeSet::from([RecordKind::Profiles, RecordKind::Spaces])
    );
    // What could not be read starts at its default.
    assert_eq!(all.profiles, emblem_domain::Profiles::default());
    assert_eq!(all.spaces, None);
    assert!(all.downloads.is_empty());

    // A host with the list read-only drops the list's record (and says so), and the file has none.
    let mut host = AppHost::new(spawn_writer(store), None, world.read_only)
        .with_world_dir(dir.path().to_path_buf());
    let mut state = BrowserState::default();
    host.persist(profiles_record(&mut state, "p2", "Work"));
    assert_eq!(host.take_dropped(), [RecordKind::Profiles]);
    host.shutdown();
    let reread = Store::open(dir.path())?;
    assert_eq!(reread.load_profiles(&FakeClock::new(0))?.list().len(), 1);
    Ok(())
}

#[test]
fn a_kind_that_could_not_be_read_is_read_only_only_while_its_profile_is_current() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let clk = clock();
    let store = Store::open(dir.path())?;
    // Personal's session could not be read at launch: its records are dropped.
    let mut host = AppHost::new(
        spawn_writer(store),
        None,
        BTreeSet::from([RecordKind::Session]),
    )
    .with_world_dir(dir.path().to_path_buf());
    let mut state = with_tab();
    host.persist(session(&mut state));
    assert_eq!(host.take_dropped(), [RecordKind::Session]);
    // In Work, with a file that read fine, a session is saved.
    host.enter_profile(&pid("p2"), &clk)?;
    host.persist(session(&mut state));
    assert!(host.take_dropped().is_empty());
    // Back in Personal, the world's file was read again (through its writer) and read fine: saved.
    host.enter_profile(&ProfileId::personal(), &clk)?;
    host.persist(session(&mut state));
    assert!(host.take_dropped().is_empty());
    host.shutdown();
    Ok(())
}

#[test]
fn a_new_profile_is_the_one_the_launch_opens_only_with_the_flag_on() {
    let on = Settings {
        flags: emblem_blueprint::Flags {
            spaces: true,
            ..emblem_blueprint::Flags::default()
        },
        ..Settings::default()
    };
    let list = emblem_domain::Profiles::from_parts(
        vec![
            DomainProfile {
                id: ProfileId::personal(),
                name: "Personal".to_owned(),
            },
            DomainProfile {
                id: pid("p2"),
                name: "Work".to_owned(),
            },
        ],
        pid("p2"),
    );
    assert_eq!(profile_to_open(&on, &list), pid("p2"));
    assert_eq!(
        profile_to_open(&Settings::default(), &list),
        ProfileId::personal()
    );
    assert_eq!(
        profile_to_open(&on, &emblem_domain::Profiles::default()),
        ProfileId::personal()
    );
}

#[test]
fn the_app_keeps_a_switch_and_a_delete_in_the_order_the_engine_sent_them() {
    use emblem_engine::WebEngine as _;
    let mut web = AppWeb::new(FakeWeb::new());
    assert_eq!(
        web.apply(&Effect::SwitchProfile {
            profile: ProfileId::personal()
        }),
        Ok(None)
    );
    assert_eq!(
        web.apply(&Effect::DeleteProfile { profile: pid("p2") }),
        Ok(None)
    );
    assert!(
        web.page.applied.is_empty(),
        "the page side never hears of either"
    );
    assert_eq!(
        web.take_owed().profile_ops,
        [
            ProfileOp::Switch(ProfileId::personal()),
            ProfileOp::Delete(pid("p2"))
        ]
    );
}

// ---- ids that were used are not made again (P5 W3) ---------------------------------------------

#[test]
fn the_ids_of_a_deleted_space_and_a_deleted_profile_are_not_made_again_after_a_restart() -> Res<()>
{
    let dir = tempfile::tempdir()?;
    {
        let mut run = Run::launch(dir.path())?;
        turn_spaces_on(&mut run)?;
        let a = run.open("https://a.example/")?;
        run.visit(a, "https://a.example/page", "A")?;
        // Personal: space 2 is made and deleted.
        assert_eq!(run.ui("space.new", json!({}))?["space"], 2);
        run.ui("space.delete", json!({}))?;
        // Work (p2): its space 2 is made and deleted, and then Work itself.
        assert_eq!(
            run.ui("profile.new", json!({ "name": "Work" }))?["id"],
            json!("p2")
        );
        assert_eq!(run.ui("space.new", json!({}))?["space"], 2);
        run.ui("space.delete", json!({}))?;
        run.ui("profile.switch", json!({ "profile": "personal" }))?;
        run.ui("profile.delete", json!({ "profile": "p2" }))?;
        assert!(!dir.path().join("Profiles/p2").exists());
        run.finish();
    }
    // A new run, nothing but the files: the list of profiles and Personal's spaces remember.
    {
        let mut run = Run::launch(dir.path())?;
        assert_eq!(run.current(), ProfileId::personal());
        assert_eq!(run.state().profiles.list().len(), 1);
        assert_eq!(run.state().spaces.list().len(), 1);
        assert_eq!(
            run.ui("space.new", json!({}))?["space"],
            3,
            "space 2 was Personal's, deleted: not made again"
        );
        assert_eq!(
            run.ui("profile.new", json!({ "name": "School" }))?["id"],
            json!("p3"),
            "p2 was deleted: not made again, so no old cookie or late erase can reach the new one"
        );
        // The new profile's own file is new: its spaces count from the start.
        assert_eq!(run.ui("space.new", json!({}))?["space"], 2);
        run.finish();
    }
    Ok(())
}

// ---- boot and a switch load the spaces (P5 W3) -------------------------------------------------

fn page_tab(n: u64, page: &str) -> Tab {
    let mut tab = Tab::new(TabId(n), Millis(0));
    tab.url = Some(url(page));
    tab.title = page.to_owned();
    tab
}

/// What the engine would have left in a profile's file: two spaces, Personal with the tabs `a` and
/// `b` (`b` selected) and Work with `c` and `d` (`c` selected), the person in Work.
fn two_spaces_state() -> BrowserState {
    let mut st = BrowserState::default();
    for (n, page) in [(1, "https://a.example/"), (2, "https://b.example/")] {
        st.apply(&Event::TabOpened(page_tab(n, page)));
    }
    st.apply(&Event::TabSelected {
        id: TabId(2),
        at: Millis(1),
    });
    st.apply(&Event::SpaceAdded {
        space: Space {
            id: SpaceId::from_raw(2),
            name: "Work".to_owned(),
            icon: "💼".to_owned(),
            shares_sign_ins: true,
            agent: false,
            accent: 0,
            new_tab: None,
        },
    });
    st.apply(&Event::SpaceEntered {
        space: SpaceId::from_raw(2),
    });
    for (n, page) in [(3, "https://c.example/"), (4, "https://d.example/")] {
        st.apply(&Event::TabOpened(page_tab(n, page)));
    }
    st.apply(&Event::TabSelected {
        id: TabId(3),
        at: Millis(2),
    });
    st
}

/// Writes the list of spaces and the session of `state` to `store`, as the engine's records.
fn write_spaces_and_session(store: &Store, state: &BrowserState) -> Res<()> {
    let entered = Event::SpaceEntered {
        space: state.spaces.current(),
    };
    let list = Persisted::from_event(&entered, state).ok_or("the list is written")?;
    let session = Persisted::companion(&entered, state).ok_or("the session is written")?;
    store.write(|tx| {
        tx.put(&list)?;
        tx.put(&session)
    })?;
    Ok(())
}

/// The world's file with the `spaces` flag on, and `p2` in the list of profiles (the person is in
/// `current`).
fn write_settings_and_profiles(dir: &Path, current: &str) -> Res<()> {
    let store = Store::open(dir)?;
    let mut st = BrowserState::default();
    let on = Settings {
        flags: emblem_blueprint::Flags {
            spaces: true,
            ..emblem_blueprint::Flags::default()
        },
        ..Settings::default()
    };
    let event = Event::SettingsChanged(on);
    st.apply(&event);
    let settings = Persisted::from_event(&event, &st).ok_or("settings are written")?;
    let event = Event::ProfileAdded {
        profile: DomainProfile {
            id: pid("p2"),
            name: "Work".to_owned(),
        },
    };
    st.apply(&event);
    st.apply(&Event::ProfileSwitched {
        profile: pid(current),
    });
    let list = Persisted::from_event(&event, &st).ok_or("the list is written")?;
    store.write(|tx| {
        tx.put(&settings)?;
        tx.put(&list)
    })?;
    Ok(())
}

fn hosts_of(tabs: &[Tab]) -> Vec<String> {
    tabs.iter()
        .filter_map(|t| t.url.as_ref().and_then(|u| u.host_str()).map(str::to_owned))
        .collect()
}

/// The restored spaces and tabs are all there, and only the shown tab has a page (R1).
fn assert_both_spaces_restored(run: &Run) {
    let st = run.state();
    let names: Vec<&str> = st.spaces.list().iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Personal", "Work"]);
    assert_eq!(st.spaces.current(), SpaceId::from_raw(2), "the saved space");
    assert_eq!(hosts_of(&st.strip.tabs), ["c.example", "d.example"]);
    let parked = st.parked.get(&SpaceId::FIRST).map(|s| s.tabs.clone());
    assert_eq!(
        parked.as_deref().map(hosts_of),
        Some(vec!["a.example".to_owned(), "b.example".to_owned()])
    );
    // The remembered tab of each space.
    assert_eq!(
        st.strip
            .selected_tab()
            .and_then(|t| t.host().map(str::to_owned)),
        Some("c.example".to_owned())
    );
    let remembered = st
        .parked
        .get(&SpaceId::FIRST)
        .and_then(|s| s.selected_tab());
    assert_eq!(
        remembered.and_then(|t| t.host().map(str::to_owned)),
        Some("b.example".to_owned())
    );
    // R1: one page for four tabs in two spaces, the shown tab's.
    assert_eq!(st.tabs_everywhere().count(), 4);
    assert_eq!(run.web.page.live().len(), 1, "{:?}", run.web.page.live());
    assert!(st.strip.selected_tab().is_some_and(|t| t.life.has_view()));
}

#[test]
fn a_launch_restores_every_space_and_the_saved_current_one_with_one_page() -> Res<()> {
    let dir = tempfile::tempdir()?;
    write_settings_and_profiles(dir.path(), "personal")?;
    {
        let store = Store::open(dir.path())?;
        write_spaces_and_session(&store, &two_spaces_state())?;
    }
    let mut run = Run::launch(dir.path())?;
    assert!(run.fell_back.is_none());
    assert_both_spaces_restored(&run);
    // The parked space comes back as the person left it, with its remembered tab woken alone.
    run.ui("space.enter", json!({ "space": 1 }))?;
    assert_eq!(
        run.state()
            .strip
            .selected_tab()
            .and_then(|t| t.host().map(str::to_owned)),
        Some("b.example".to_owned())
    );
    assert_eq!(
        hosts_of(&run.state().strip.tabs),
        ["a.example", "b.example"]
    );
    run.finish();
    Ok(())
}

#[test]
fn a_switch_to_a_profile_restores_its_spaces_and_the_saved_current_one_with_one_page() -> Res<()> {
    let dir = tempfile::tempdir()?;
    // Personal is the world's file: its own single tab. Work (p2) has the two spaces.
    write_settings_and_profiles(dir.path(), "personal")?;
    {
        let work = Store::open_profile(dir.path(), &pid("p2"))?;
        write_spaces_and_session(&work, &two_spaces_state())?;
    }
    let mut run = Run::launch(dir.path())?;
    assert_eq!(run.current(), ProfileId::personal());
    assert_eq!(run.state().spaces.list().len(), 1, "Personal has one space");
    // Its only tab is a blank one (no session was written): no view for it (P6).
    assert_eq!(run.web.page.live().len(), 0);

    run.ui("profile.switch", json!({ "profile": "p2" }))?;

    assert_eq!(run.current(), pid("p2"));
    assert_both_spaces_restored(&run);
    // And back: Personal is its one space again, and Work's pages are gone.
    run.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert_eq!(run.state().spaces.list().len(), 1);
    assert!(run.state().parked.is_empty());
    assert_eq!(run.web.page.live().len(), 0);
    run.finish();
    Ok(())
}

#[test]
fn a_profile_file_from_before_spaces_opens_as_its_one_home_space_with_its_tabs() -> Res<()> {
    // A session of two tabs and no list of spaces: Review Focus 4, at launch and by a switch.
    let dir = tempfile::tempdir()?;
    write_settings_and_profiles(dir.path(), "personal")?;
    let mut old = BrowserState::default();
    for (n, page) in [(1, "https://old1.example/"), (2, "https://old2.example/")] {
        old.apply(&Event::TabOpened(page_tab(n, page)));
    }
    old.apply(&Event::TabSelected {
        id: TabId(2),
        at: Millis(1),
    });
    let session = Persisted::from_event(
        &Event::TabSelected {
            id: TabId(2),
            at: Millis(1),
        },
        &old,
    )
    .ok_or("a selection is written")?;
    for store in [
        Store::open(dir.path())?,
        Store::open_profile(dir.path(), &pid("p2"))?,
    ] {
        store.write(|tx| tx.put(&session))?;
    }
    let mut run = Run::launch(dir.path())?;
    assert_eq!(run.state().spaces.list().len(), 1);
    assert_eq!(run.state().spaces.current_space().name, "Personal");
    assert_eq!(
        hosts_of(&run.state().strip.tabs),
        ["old1.example", "old2.example"]
    );
    assert_eq!(run.web.page.live().len(), 1);

    run.ui("profile.switch", json!({ "profile": "p2" }))?;
    // The profile's home space is named after it, and its tabs are all there.
    assert_eq!(run.state().spaces.list().len(), 1);
    assert_eq!(run.state().spaces.current_space().name, "Work");
    assert_eq!(
        hosts_of(&run.state().strip.tabs),
        ["old1.example", "old2.example"]
    );
    assert_eq!(run.web.page.live().len(), 1);
    run.finish();
    Ok(())
}

// ---- a profile whose files could not be removed (P5 F1) ----------------------------------------

fn pending_file(dir: &Path) -> PathBuf {
    dir.join(emblem_store::PENDING_REMOVE_FILE)
}

#[test]
fn a_delete_that_could_not_remove_the_files_says_so_lists_the_folder_and_the_next_launch_removes_it()
-> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;
    // A delete that works says nothing about files and lists nothing.
    run.ui("profile.new", json!({ "name": "Gone" }))?;
    run.ui("profile.switch", json!({ "profile": "personal" }))?;
    let answer = run.ui("profile.delete", json!({ "profile": "p2" }))?;
    assert!(answer.get("filesNotRemoved").is_none(), "{answer}");
    assert!(!dir.path().join("Profiles/p2").exists());
    assert!(!pending_file(dir.path()).exists());

    // A delete whose file is open in another Emblem: the answer says the files stayed.
    run.ui("profile.new", json!({ "name": "Work" }))?;
    run.ui("profile.switch", json!({ "profile": "personal" }))?;
    let folder = dir.path().join("Profiles/p3");
    assert!(folder.join("emblem.redb").is_file());
    let elsewhere = Store::open_profile(dir.path(), &pid("p3"))?;
    let answer = run.ui("profile.delete", json!({ "profile": "p3" }))?;
    assert_eq!(answer["filesNotRemoved"], json!(true), "{answer}");
    assert_eq!(answer["id"], json!("p3"), "the rest of the answer is kept");
    assert!(folder.join("emblem.redb").is_file(), "it is still there");
    assert_eq!(std::fs::read_to_string(pending_file(dir.path()))?, "p3\n");
    assert!(
        run.state().profiles.get(&pid("p3")).is_none(),
        "gone from the list"
    );
    // The flag is for that one answer: the next command does not carry it.
    let next = run.ui("profile.rename", json!({ "name": "Me" }))?;
    assert!(next.get("filesNotRemoved").is_none());
    run.finish();

    // A launch while the file is still open elsewhere tries and fails: it stays listed.
    let run = Run::launch(dir.path())?;
    assert!(folder.join("emblem.redb").is_file());
    assert_eq!(std::fs::read_to_string(pending_file(dir.path()))?, "p3\n");
    run.finish();

    // The next launch, with the file free, removes the folder and the list.
    drop(elsewhere);
    let run = Run::launch(dir.path())?;
    assert!(!folder.exists(), "the folder is gone");
    assert!(!pending_file(dir.path()).exists(), "and so is the list");
    assert!(
        dir.path().join("emblem.redb").is_file(),
        "the world's file stays"
    );
    run.finish();
    Ok(())
}

#[test]
fn the_launch_skips_a_bad_line_and_leaves_alone_a_profile_the_list_has() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;
    run.ui("profile.new", json!({ "name": "Work" }))?;
    run.ui("profile.switch", json!({ "profile": "personal" }))?;
    run.finish();
    // A leftover folder (`p9`) that is not in the list, one that is (`p2`), a file that must not go.
    drop(Store::open_profile(dir.path(), &pid("p9"))?);
    std::fs::write(dir.path().join("keep.txt"), b"mine")?;
    std::fs::write(
        pending_file(dir.path()),
        "../keep.txt\npersonal\n\nnot an id\np2\n/etc\nP9\np9\n",
    )?;

    let run = Run::launch(dir.path())?;
    assert!(
        !dir.path().join("Profiles/p9").exists(),
        "the one that was listed went"
    );
    assert!(
        dir.path().join("Profiles/p2/emblem.redb").is_file(),
        "p2 is in the list of profiles: the note is old, the folder is not removed"
    );
    assert_eq!(std::fs::read(dir.path().join("keep.txt"))?, b"mine");
    assert!(dir.path().join("emblem.redb").is_file());
    assert!(!pending_file(dir.path()).exists());
    assert!(run.state().profiles.get(&pid("p2")).is_some());
    run.finish();
    Ok(())
}

// ---- one launch function (P5 F1) ----------------------------------------------------------------

#[test]
fn the_launch_state_is_the_one_a_switch_builds_and_carries_the_facts_it_is_given() -> Res<()> {
    let dir = tempfile::tempdir()?;
    write_settings_and_profiles(dir.path(), "p2")?;
    {
        let store = Store::open_profile(dir.path(), &pid("p2"))?;
        write_spaces_and_session(&store, &two_spaces_state())?;
    }
    let profile = open_profile_in(dir.path().to_path_buf(), clock().as_ref())
        .map_err(|e| format!("{e:?}"))?;
    let Launch {
        state,
        session,
        host,
    } = boot(
        profile,
        LaunchFacts {
            world_is_test: true,
            kill_for_test: true,
            sheets_missing: true,
            pip_missing: true,
            has_inspector: true,
            reader_missing: true,
            content_rules_missing: true,
            can_clear_site_data: true,
            ..LaunchFacts::default()
        },
    );
    // The facts of the machine (P3e F1, PT-10: the inspector too, or `page.inspect` would be
    // `Unavailable` for everyone; G-13: reader_missing and content_rules_missing too).
    assert!(
        state.world_is_test
            && state.kill_for_test
            && state.sheets_missing
            && state.pip_missing
            && state.has_inspector
            && state.reader_missing
            && state.content_rules_missing
            && state.can_clear_site_data
    );
    // The world's: the settings and the list of profiles, with p2 current.
    assert!(state.settings.flags.spaces);
    assert_eq!(state.profiles.current(), &pid("p2"));
    assert_eq!(
        host.current_profile(),
        &pid("p2"),
        "the host writes to p2's file"
    );
    // The profile's: the spaces its file holds, and the session to restore.
    assert_eq!(state.spaces.list().len(), 2);
    assert_eq!(state.spaces.current(), SpaceId::from_raw(2));
    assert_eq!(session.map(|s| s.spaces.len()), Some(1));
    drop(host);
    Ok(())
}

// ---- private tabs in a parked space, in files (P5 F1) -------------------------------------------

#[cfg(unix)]
fn private_tab(run: &mut Run, page: &str) -> Res<TabId> {
    let out = run.ui("tab.new", json!({ "url": page, "private": true }))?;
    Ok(serde_json::from_value(out["id"].clone())?)
}

/// Is `needle` in the bytes of any file under `dir` (read, never changed)?
#[cfg(unix)]
fn files_mentioning(dir: &Path, needle: &str) -> Vec<PathBuf> {
    files_under(dir)
        .into_iter()
        .filter(|file| {
            std::fs::read(file)
                .is_ok_and(|bytes| bytes.windows(needle.len()).any(|w| w == needle.as_bytes()))
        })
        .collect()
}

#[cfg(unix)]
const SECRETS: [&str; 6] = [
    "secret-one",
    "secret-two",
    "hunter2",
    "Secret one title",
    "Secret two title",
    "Secret three",
];

#[cfg(unix)]
fn assert_no_secret_in_any_file(dir: &Path, when: &str) {
    for needle in SECRETS {
        let found = files_mentioning(dir, needle);
        assert!(found.is_empty(), "{when}: {needle} is in {found:?}");
    }
}

/// A private tab in the space that is parked, one in the space that is shown, and a normal page in
/// each: what the person did in a profile with two spaces.
#[cfg(unix)]
fn private_tabs_in_two_spaces(run: &mut Run, suffix: &str) -> Res<(TabId, TabId)> {
    let normal = run.open(&format!("https://normal-{suffix}.example/"))?;
    run.visit(
        normal,
        &format!("https://normal-{suffix}.example/page"),
        &format!("Normal {suffix} page"),
    )?;
    let parked = private_tab(
        run,
        &format!("https://secret-one.example/{suffix}?q=hunter2"),
    )?;
    run.visit(
        parked,
        "https://secret-one.example/more",
        "Secret one title",
    )?;
    // Space 1 is left (and parked) with the private tab in it.
    run.ui("space.new", json!({ "name": "Second" }))?;
    let shown = private_tab(run, &format!("https://secret-two.example/{suffix}"))?;
    run.visit(shown, "https://secret-two.example/more", "Secret two title")?;
    // A normal tab afterwards: the session is written again with the private ones still open.
    let after = run.open(&format!("https://after-{suffix}.example/"))?;
    run.visit(after, &format!("https://after-{suffix}.example/"), "After")?;
    assert!(
        run.state()
            .parked
            .values()
            .flat_map(|s| s.tabs.iter())
            .any(|t| t.private)
    );
    assert!(run.state().strip.tabs.iter().any(|t| t.private));
    Ok((parked, shown))
}

// Scans `emblem.redb` while `Store` still holds it open (POSIX advisory lock; see above).
#[test]
#[cfg(unix)]
fn private_tabs_in_a_parked_space_and_in_the_shown_one_of_two_profiles_leave_no_byte_in_any_file()
-> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;

    // Personal: a private tab in each of two spaces, then everything written.
    let (parked, shown) = private_tabs_in_two_spaces(&mut run, "a")?;
    run.host.flush();
    assert_no_secret_in_any_file(dir.path(), "Personal, private tabs open");
    // The scan can see what it looks for: the normal pages are in the world's file.
    assert!(
        !files_mentioning(dir.path(), "normal-a.example").is_empty(),
        "a normal page of Personal is in a file"
    );

    // The private tabs are closed (a switch needs none open), one of them in the parked space.
    run.ui("tab.close", json!({ "id": shown.0 }))?;
    run.ui("space.enter", json!({ "space": 1 }))?;
    run.ui("tab.close", json!({ "id": parked.0 }))?;
    run.ui("profile.new", json!({ "name": "Work" }))?;
    assert_eq!(run.current(), pid("p2"));

    // Work, its own file: the same, with the private tabs still open when it is flushed.
    private_tabs_in_two_spaces(&mut run, "b")?;
    run.host.flush();
    assert!(dir.path().join("Profiles/p2/emblem.redb").is_file());
    assert_no_secret_in_any_file(dir.path(), "Work, private tabs open");
    assert!(
        files_mentioning(dir.path(), "normal-b.example")
            .iter()
            .any(|f| f.starts_with(dir.path().join("Profiles/p2"))),
        "a normal page of Work is in Work's file"
    );
    // And after everything is written and every file let go of.
    run.finish();
    assert_no_secret_in_any_file(dir.path(), "after the quit");
    Ok(())
}

// ---- what a switch waits for (P5 F1) --------------------------------------------------------------

#[test]
fn a_switch_into_a_profile_with_two_thousand_history_rows_and_a_hundred_tabs_is_timed() -> Res<()> {
    use std::time::Instant;

    let dir = tempfile::tempdir()?;
    // Personal (the world's file): 2,000 history rows and a session of 100 tabs.
    {
        let store = Store::open(dir.path())?;
        let mut state = with_tab();
        let mut records = Vec::new();
        for n in 0..2_000_u64 {
            records.push(visit(
                &mut state,
                &format!("https://site-{n}.example/page"),
                n + 1,
            ));
        }
        let mut tabs = BrowserState::default();
        let mut last = None;
        for n in 1..=100_u64 {
            let tab = page_tab(n, &format!("https://tab-{n}.example/"));
            let event = Event::TabOpened(tab);
            tabs.apply(&event);
            last = Persisted::from_event(&event, &tabs);
        }
        store.write(|tx| {
            for record in &records {
                tx.put(record)?;
            }
            if let Some(session) = &last {
                tx.put(session)?;
            }
            Ok(())
        })?;
    }
    write_settings_and_profiles(dir.path(), "p2")?;
    // The person is in p2 (empty); the switch goes to Personal and reads all of that.
    let mut run = Run::launch(dir.path())?;
    assert_eq!(run.current(), pid("p2"));
    run.host.flush();

    // The read the window waits for, alone: the writer's flush and the loads of the file.
    let clk = clock();
    let started = Instant::now();
    let part = run.host.enter_profile(&ProfileId::personal(), &clk)?;
    let read = started.elapsed();
    assert_eq!(part.history.entries.len(), 2_000);
    assert_eq!(part.session.as_ref().map(|s| s.tabs.len()), Some(100));
    // Back to p2 so the whole switch can be timed from the same place.
    run.host.enter_profile(&pid("p2"), &clk)?;

    // The whole `profile.switch`: the engine's half, the read, the state, the restore of 100 tabs.
    let started = Instant::now();
    run.ui("profile.switch", json!({ "profile": "personal" }))?;
    let whole = started.elapsed();
    assert_eq!(run.history().len(), 2_000);
    assert_eq!(run.state().strip.tabs.len(), 100);
    assert_eq!(run.web.page.live().len(), 1, "R1: one view");
    crate::wiring::log(&format!(
        "profile switch with 2,000 history rows and 100 tabs: read {read:?}, whole {whole:?}"
    ));
    // Not a performance gate (other builds share the machine): only a guard against a switch that
    // waits for seconds.
    assert!(whole < std::time::Duration::from_secs(5), "{whole:?}");
    run.finish();
    Ok(())
}

// ---- the zoom of a site (#9) ---------------------------------------------------------------------

/// The levels the web engine was given, in order, from the effect `from` on.
fn levels_given(run: &Run, from: usize) -> Vec<u16> {
    run.web.page.applied[from..]
        .iter()
        .filter_map(|e| match e {
            Effect::SetPageZoom { permille, .. } => Some(*permille),
            _ => None,
        })
        .collect()
}

fn zoomed_sites(run: &Run) -> Vec<(String, u16)> {
    run.state()
        .zoom
        .sites()
        .map(|(host, level)| (host.to_owned(), level.permille))
        .collect()
}

/// The acceptance of #9, over real files: a zoomed site is at its size after a relaunch, a private
/// tab's zoom is in no file and in no normal tab, and a site taken off the list stays off it.
#[test]
fn a_zoomed_site_keeps_its_size_after_a_relaunch_and_a_private_one_is_forgotten() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    let secret = run.ui(
        "tab.new",
        json!({ "url": "https://zoom-secret.example/", "private": true }),
    )?;
    run.ui("page.zoom", json!({ "step": "in", "id": secret["id"] }))?;
    let back = run.open("https://back.example/")?;
    run.ui("page.zoom", json!({ "step": "in", "id": back.0 }))?;
    run.ui("page.zoom", json!({ "step": "reset", "id": back.0 }))?;
    let a = run.open("https://a.example/")?;
    run.visit(a, "https://a.example/page", "A")?;
    run.ui("page.zoom", json!({ "step": "in" }))?;
    run.ui("page.zoom", json!({ "step": "in" }))?;
    run.finish();
    for file in files_under(dir.path()) {
        let bytes = std::fs::read(&file)?;
        assert!(
            !bytes.windows(11).any(|w| w == b"zoom-secret"),
            "{}",
            file.display()
        );
    }

    // Relaunched: the one page the restore makes a view for is at its site's size at once.
    let mut run = Run::launch(dir.path())?;
    assert_eq!(zoomed_sites(&run), [("a.example".to_owned(), 1210)]);
    assert_eq!(levels_given(&run, 0), [1210]);
    // A normal tab on the site the private tab zoomed: actual size.
    let from = run.web.page.applied.len();
    run.open("https://zoom-secret.example/")?;
    assert!(levels_given(&run, from).is_empty());
    run.ui("zoom.remove", json!({ "host": "a.example" }))?;
    assert_eq!(levels_given(&run, from), [1000]);
    run.finish();

    let run = Run::launch(dir.path())?;
    assert!(zoomed_sites(&run).is_empty());
    assert!(levels_given(&run, 0).is_empty());
    run.finish();
    Ok(())
}

/// The sizes are the profile's, like its other lists of sites: every Space of it shares them, another
/// profile has its own, and a deleted profile's go with its folder.
#[test]
fn the_zoomed_sites_are_the_profiles_shared_by_its_spaces_and_deleted_with_it() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    turn_spaces_on(&mut run)?;
    run.open("https://a.example/")?;
    run.ui("page.zoom", json!({ "step": "in" }))?;
    run.ui("space.new", json!({ "name": "Second" }))?;
    let from = run.web.page.applied.len();
    run.open("https://a.example/two")?;
    assert_eq!(levels_given(&run, from), [1100]);

    run.ui("profile.new", json!({ "name": "Work" }))?;
    assert!(zoomed_sites(&run).is_empty());
    let from = run.web.page.applied.len();
    run.open("https://a.example/")?;
    assert!(levels_given(&run, from).is_empty());
    run.open("https://zoom-work.example/")?;
    run.ui("page.zoom", json!({ "step": "out" }))?;

    run.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert_eq!(zoomed_sites(&run), [("a.example".to_owned(), 1100)]);
    run.ui("profile.switch", json!({ "profile": "p2" }))?;
    assert_eq!(zoomed_sites(&run), [("zoom-work.example".to_owned(), 909)]);
    run.ui("profile.delete", json!({ "profile": "p2" }))?;
    assert_eq!(zoomed_sites(&run), [("a.example".to_owned(), 1100)]);
    run.finish();
    for file in files_under(dir.path()) {
        let bytes = std::fs::read(&file)?;
        assert!(
            !bytes.windows(9).any(|w| w == b"zoom-work"),
            "{}",
            file.display()
        );
    }
    Ok(())
}

/// The New Tab sites are a space's, and the spaces a profile's: another profile's space of the same
/// number shows the shared ones, and each finds its own after a relaunch.
#[test]
fn a_spaces_new_tab_sites_belong_to_its_profile_and_survive_a_relaunch() -> Res<()> {
    let dir = tempfile::tempdir()?;
    let mut run = Run::launch(dir.path())?;
    let pinned = |run: &Run| -> Vec<String> {
        let shown = run.state().new_tab().into_owned();
        shown
            .pinned_shortcuts
            .into_iter()
            .map(|s| s.label)
            .collect()
    };
    let pin = |run: &mut Run, host: &str| -> Res<()> {
        let mut next = run.state().new_tab().into_owned();
        next.pinned_shortcuts
            .push(emblem_blueprint::NewTabShortcut {
                label: host.to_owned(),
                url: format!("https://{host}/"),
            });
        run.ui("window.setNewTab", json!({ "settings": next }))?;
        Ok(())
    };
    pin(&mut run, "shared.example")?;
    turn_spaces_on(&mut run)?;
    pin(&mut run, "mine.example")?;
    run.ui("profile.new", json!({ "name": "Work" }))?;
    assert_eq!(pinned(&run), ["shared.example"]);
    pin(&mut run, "job.example")?;
    run.finish();

    let mut run = Run::launch(dir.path())?;
    assert_eq!(pinned(&run), ["shared.example", "job.example"]);
    run.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert_eq!(pinned(&run), ["shared.example", "mine.example"]);
    run.finish();
    Ok(())
}
