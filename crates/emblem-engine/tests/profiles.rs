//! Profiles (P5, S3) through `Engine::execute`, with the real registry and the fakes of
//! `emblem-testkit`: `profile.new`, `profile.rename`, `profile.switch` and `profile.delete`, and
//! `Engine::install_state`, which the app calls when the person switches.
//!
//! The engine names no store type and opens no file, so the app's half of a switch is played here by
//! `Phone`: it routes each record to the file of the profile that is current (the world's records
//! apart), and on `Effect::SwitchProfile` it builds the new state from what that profile's file
//! holds, installs it and runs `session.restore`, as the app does (`apps/emblem/src/wiring.rs`
//! has the real one, tested over real files).
//!
//! Every step checks that the state tells the truth about the web views (R1).

use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Arc;

use emblem_blueprint::{Flags, Settings};
use emblem_domain::history::Entry;
use emblem_domain::{BrowserState, History, ProfileParts, SessionDoc};
use emblem_engine::{
    Call, Capabilities, Effect, Engine, EngineError, Host, INTERNAL_PAGE_REFUSED, Outcome,
    Registry, WebEngine, WebError, WebEvent, cmds,
};
use emblem_primitives::{DownloadId, ErrorCode, ProfileId, ReplyId, SiteUrl, SurfaceId, TabId};
use emblem_store::{Persisted, Record};
use emblem_testkit::{FakeClock, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

fn pid(s: &str) -> ProfileId {
    ProfileId::parse(s).unwrap_or_else(|_| ProfileId::personal())
}

fn url(s: &str) -> Res<SiteUrl> {
    Ok(SiteUrl::parse(s)?)
}

/// The records of one profile's file, in the order they were written.
type File = Vec<Record>;

/// The app's side of the engine, with the files kept in memory.
struct Routed {
    /// The profile whose file takes everything but the world's records.
    current: ProfileId,
    /// `Record::Settings` and `Record::Profiles`: the world file's.
    world: File,
    /// The other records, by the profile that was current when they were written.
    files: BTreeMap<ProfileId, File>,
    replies: Vec<(ReplyId, Result<Value, EngineError>)>,
}

impl Default for Routed {
    fn default() -> Routed {
        Routed {
            current: ProfileId::personal(),
            world: Vec::new(),
            files: BTreeMap::new(),
            replies: Vec::new(),
        }
    }
}

impl Host for Routed {
    fn persist(&mut self, p: Persisted<Record>) {
        let record = p.into_inner();
        match record {
            Record::Settings(_) | Record::Profiles(_) => self.world.push(record),
            other => self
                .files
                .entry(self.current.clone())
                .or_default()
                .push(other),
        }
    }

    fn reply(&mut self, id: ReplyId, v: Result<Value, EngineError>) {
        self.replies.push((id, v));
    }
}

impl Routed {
    /// What the file of `profile` holds, read back the way the store's loaders do: the last session,
    /// the last record of each page.
    fn loaded(&self, profile: &ProfileId) -> (Option<SessionDoc>, History) {
        let mut session = None;
        let mut history = History::default();
        for record in self.files.get(profile).into_iter().flatten() {
            match record {
                Record::Session(doc) => session = Some(doc.clone()),
                Record::Visit { key, entry } => {
                    let entry: Entry = entry.clone();
                    history.entries.insert(key.clone(), entry);
                }
                _ => {}
            }
        }
        (session, history)
    }

    /// Every URL any record of `profile`'s file or the world's mentions, as text.
    fn text_of(&self, profile: &ProfileId) -> String {
        let all: Vec<String> = self
            .files
            .get(profile)
            .into_iter()
            .flatten()
            .chain(self.world.iter())
            .map(|r| format!("{r:?}"))
            .collect();
        all.join("\n")
    }
}

struct Phone {
    engine: Engine,
    web: FakeWeb,
    host: Routed,
    /// How many of `web.applied` the phone has looked at.
    seen: usize,
    /// The profiles `Effect::DeleteProfile` named, in order.
    deleted: Vec<ProfileId>,
    /// The profiles `Effect::SwitchProfile` named, in order.
    switched: Vec<ProfileId>,
}

fn spaces_on() -> Settings {
    Settings {
        flags: Flags {
            spaces: true,
            ..Flags::default()
        },
        ..Settings::default()
    }
}

impl Phone {
    fn new() -> Res<Phone> {
        Phone::with_state(BrowserState {
            settings: spaces_on(),
            ..BrowserState::default()
        })
    }

    fn with_state(state: BrowserState) -> Res<Phone> {
        let clock = Arc::new(FakeClock::new(1_000));
        Ok(Phone {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock),
            web: FakeWeb::new(),
            host: Routed::default(),
            seen: 0,
            deleted: Vec::new(),
            switched: Vec::new(),
        })
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    /// The state agrees with the web engine about who has a view, and nothing was refused for an
    /// internal page.
    fn check(&self) -> Result<(), EngineError> {
        let mut in_state: Vec<TabId> = self
            .state()
            .strip
            .tabs
            .iter()
            .chain(self.state().parked.values().flat_map(|s| s.tabs.iter()))
            .filter(|t| t.life.has_view())
            .map(|t| t.id)
            .collect();
        in_state.sort();
        let refused = self
            .engine
            .last_effect_errors()
            .iter()
            .any(|e| e.message.starts_with(INTERNAL_PAGE_REFUSED));
        if in_state != self.web.live() || refused {
            return Err(EngineError::new(
                ErrorCode::Internal,
                format!(
                    "state {in_state:?} vs web {:?}, refused {refused}",
                    self.web.live()
                ),
            ));
        }
        Ok(())
    }

    /// What the app does after a call: the switches and the deletes the engine asked for.
    fn settle(&mut self) -> Result<(), EngineError> {
        let new: Vec<Effect> = self.web.applied[self.seen..].to_vec();
        self.seen = self.web.applied.len();
        for effect in new {
            match effect {
                Effect::SwitchProfile { profile } => self.swap(profile)?,
                Effect::DeleteProfile { profile } => self.deleted.push(profile),
                _ => {}
            }
        }
        Ok(())
    }

    /// The app's half of `Effect::SwitchProfile`.
    fn swap(&mut self, target: ProfileId) -> Result<(), EngineError> {
        self.switched.push(target.clone());
        self.host.current = target.clone();
        let (session, history) = self.host.loaded(&target);
        let profile =
            self.state().profiles.get(&target).cloned().ok_or_else(|| {
                EngineError::new(ErrorCode::Internal, "the switch names no profile")
            })?;
        let parts = ProfileParts {
            history,
            ..ProfileParts::empty(&profile)
        };
        self.engine.install_state(
            |old| old.enter_profile(parts),
            &mut self.web,
            &mut self.host,
        );
        let doc = session
            .and_then(|d| serde_json::to_value(d).ok())
            .unwrap_or_else(|| json!({ "version": 1, "tabs": [] }));
        self.engine.execute(
            "session.restore",
            json!({ "doc": doc }),
            Call::internal(),
            &mut self.web,
            &mut self.host,
        )?;
        self.seen = self.web.applied.len();
        Ok(())
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Outcome<Value>, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.settle()?;
        self.check()?;
        out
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

    fn script(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        match self.exec(id, params, Call::script())? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn web_event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        let out = self.engine.on_web_event(e, &mut self.web, &mut self.host);
        self.settle()?;
        self.check()?;
        out
    }

    fn open(&mut self, page: &str) -> Res<TabId> {
        let out = self.ui("tab.new", json!({ "url": page }))?;
        Ok(serde_json::from_value(out["id"].clone())?)
    }

    /// Tab `tab` commits `page` and gets its title, as a page that loaded does.
    fn visit(&mut self, tab: TabId, page: &str, title: &str) -> Res<()> {
        self.web_event(WebEvent::Committed {
            tab,
            url: url(page)?,
        })?;
        self.web_event(WebEvent::LoadFinished { tab })?;
        self.web_event(WebEvent::Title {
            tab,
            title: title.to_owned(),
        })?;
        Ok(())
    }

    fn current(&self) -> &ProfileId {
        self.state().profiles.current()
    }

    fn urls(&self) -> Vec<String> {
        self.state()
            .strip
            .tabs
            .iter()
            .filter_map(|t| t.url.as_ref().map(|u| u.as_str().to_owned()))
            .collect()
    }

    fn history_urls(&self) -> Vec<String> {
        let mut urls: Vec<String> = self
            .state()
            .history
            .entries
            .values()
            .map(|e| e.url.as_str().to_owned())
            .collect();
        urls.sort();
        urls
    }

    fn destroyed_since(&self, from: usize) -> Vec<TabId> {
        self.web.applied[from..]
            .iter()
            .filter_map(|e| match e {
                Effect::DestroyView { tab, snapshot } => {
                    assert!(!snapshot, "a switch keeps no picture of the page it leaves");
                    Some(*tab)
                }
                _ => None,
            })
            .collect()
    }
}

fn code<T>(r: Result<T, EngineError>) -> Res<ErrorCode> {
    match r {
        Ok(_) => Err("expected an error".into()),
        Err(e) => Ok(e.code),
    }
}

fn message<T>(r: Result<T, EngineError>) -> Res<String> {
    match r {
        Ok(_) => Err("expected an error".into()),
        Err(e) => Ok(e.message),
    }
}

// ---- the flag ----------------------------------------------------------------------------------

#[test]
fn with_the_flag_off_the_profile_commands_say_unavailable_and_change_nothing() -> Res<()> {
    let mut w = Phone::with_state(BrowserState::default())?;
    let a = w.open("https://a.example/")?;
    let before_effects = w.web.applied.len();
    let before_records = w.host.world.len();
    for (id, params) in [
        ("profile.new", json!({ "name": "Work" })),
        ("profile.rename", json!({ "name": "Me" })),
        ("profile.switch", json!({ "profile": "personal" })),
        ("profile.delete", json!({ "profile": "p2" })),
    ] {
        for call in [Call::ui(), Call::script()] {
            let got = w.exec(id, params.clone(), call);
            assert_eq!(code(got)?, ErrorCode::Unavailable, "{id}");
        }
    }
    assert_eq!(w.web.applied.len(), before_effects);
    assert_eq!(w.host.world.len(), before_records);
    assert_eq!(w.state().profiles.list().len(), 1);
    assert!(w.state().strip.get(a).is_some());
    Ok(())
}

#[test]
fn the_profile_commands_are_for_the_window_and_scripts_only() -> Res<()> {
    let mut w = Phone::new()?;
    for id in [
        "profile.new",
        "profile.rename",
        "profile.switch",
        "profile.delete",
    ] {
        let got = w.exec(
            id,
            json!({ "name": "x", "profile": "personal" }),
            Call::internal(),
        );
        assert_eq!(code(got)?, ErrorCode::SurfaceDenied, "{id}");
    }
    Ok(())
}

// ---- new ---------------------------------------------------------------------------------------

#[test]
fn a_new_profile_is_added_entered_and_opens_with_one_blank_tab_and_no_view() -> Res<()> {
    let mut w = Phone::new()?;
    let a = w.open("https://a.example/")?;
    let b = w.open("https://b.example/")?;
    w.open("https://c.example/")?;
    let from = w.web.applied.len();

    let made = w.ui("profile.new", json!({ "name": "  Work  " }))?;

    assert_eq!(made, json!({ "id": "p2", "name": "Work" }));
    assert_eq!(w.current(), &pid("p2"));
    assert_eq!(w.state().profiles.list().len(), 2);
    assert_eq!(w.state().profiles.current_profile().name, "Work");
    // Every view the leaving profile had was destroyed, with no picture, before the switch.
    let mut gone = w.destroyed_since(from);
    gone.sort();
    assert!(
        gone.len() == 3 && gone.contains(&a) && gone.contains(&b),
        "{gone:?}"
    );
    assert_eq!(w.switched, [pid("p2")]);
    // The new profile has one blank tab and nothing else (R1): a blank tab has no view until its
    // first navigation (P6), and its tab is not one of the old ones: a late event of a destroyed
    // view finds no tab.
    assert_eq!(w.state().strip.tabs.len(), 1);
    assert!(w.state().strip.tabs[0].is_blank());
    assert!(w.web.live().is_empty());
    assert!(![a, b, TabId(3)].contains(&w.state().strip.tabs[0].id));
    assert!(w.state().history.entries.is_empty());
    // Its first space is named after it.
    assert_eq!(w.state().spaces.current_space().name, "Work");
    // The registry reached the world's file, once the switch made it current.
    let registry = w
        .host
        .world
        .iter()
        .rev()
        .find_map(|r| match r {
            Record::Profiles(doc) => Some(doc.clone()),
            _ => None,
        })
        .ok_or("no registry record")?;
    assert_eq!(registry.current, pid("p2"));
    assert_eq!(registry.list.len(), 2);
    Ok(())
}

#[test]
fn a_late_event_of_a_destroyed_view_touches_nothing_in_the_new_profile() -> Res<()> {
    let mut w = Phone::new()?;
    let a = w.open("https://a.example/")?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    let before = w.state().strip.clone();
    w.web_event(WebEvent::Title {
        tab: a,
        title: "late".to_owned(),
    })?;
    w.web_event(WebEvent::Committed {
        tab: a,
        url: url("https://late.example/")?,
    })?;
    assert_eq!(w.state().strip, before);
    assert!(w.state().history.entries.is_empty());
    Ok(())
}

#[test]
fn the_name_of_a_new_profile_is_cleaned_or_refused() -> Res<()> {
    let mut w = Phone::new()?;
    for bad in ["", "   ", "\u{7}", "a\nb", &"x".repeat(41)] {
        let got = w.ui("profile.new", json!({ "name": bad }));
        assert_eq!(code(got)?, ErrorCode::BadParams, "{bad:?}");
    }
    assert_eq!(w.state().profiles.list().len(), 1, "nothing was made");
    assert!(w.switched.is_empty());
    // Forty characters are fine, and a name is trimmed.
    let made = w.ui(
        "profile.new",
        json!({ "name": format!("  {}  ", "y".repeat(40)) }),
    )?;
    assert_eq!(made["name"], json!("y".repeat(40)));
    Ok(())
}

#[test]
fn profile_ids_count_on_and_a_deleted_one_is_not_made_again_while_a_higher_one_lives() -> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "One" }))?;
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    let second = w.ui("profile.new", json!({ "name": "Two" }))?;
    assert_eq!(second["id"], json!("p3"));
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    w.ui("profile.delete", json!({ "profile": "p2" }))?;
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert_eq!(
        w.ui("profile.new", json!({ "name": "Three" }))?["id"],
        json!("p4")
    );
    Ok(())
}

#[test]
fn the_id_of_the_highest_profile_is_not_made_again_after_it_is_deleted() -> Res<()> {
    let mut w = Phone::new()?;
    let first = w.ui("profile.new", json!({ "name": "One" }))?;
    assert_eq!(first["id"], json!("p2"));
    // Deleted while current: the app removes its folder and erases its WebKit store (which may be
    // retried later: an id that came back could have its new data erased by that retry).
    w.ui("profile.delete", json!({}))?;
    assert_eq!(w.state().profiles.list().len(), 1);
    let again = w.ui("profile.new", json!({ "name": "Two" }))?;
    assert_eq!(again["id"], json!("p3"), "p2 is not given again");
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    w.ui("profile.delete", json!({ "profile": "p3" }))?;
    assert_eq!(
        w.ui("profile.new", json!({ "name": "Three" }))?["id"],
        json!("p4")
    );
    Ok(())
}

#[test]
fn a_new_profile_takes_the_stored_mark_when_it_is_higher_than_the_list_needs() -> Res<()> {
    // A registry read from a file that remembers p2 to p6 were made and the last ones deleted.
    let mut w = Phone::with_state(BrowserState {
        settings: spaces_on(),
        profiles: emblem_domain::Profiles::default().with_next(7),
        ..BrowserState::default()
    })?;
    assert_eq!(
        w.ui("profile.new", json!({ "name": "Seven" }))?["id"],
        json!("p7")
    );
    Ok(())
}

#[test]
fn there_are_at_most_sixteen_profiles() -> Res<()> {
    let mut w = Phone::new()?;
    for n in 2..=16 {
        let made = w.ui("profile.new", json!({ "name": format!("P{n}") }))?;
        assert_eq!(made["id"], json!(format!("p{n}")));
    }
    assert_eq!(w.state().profiles.list().len(), 16);
    let got = w.ui("profile.new", json!({ "name": "One too many" }));
    assert_eq!(code(got)?, ErrorCode::Unavailable);
    assert_eq!(w.state().profiles.list().len(), 16);
    Ok(())
}

// ---- switch ------------------------------------------------------------------------------------

#[test]
fn switching_back_restores_the_first_profiles_tabs_and_history_with_one_view() -> Res<()> {
    let mut w = Phone::new()?;
    let a = w.open("https://a.example/")?;
    w.visit(a, "https://a.example/page", "A page")?;
    let b = w.open("https://b.example/")?;
    w.visit(b, "https://b.example/", "B")?;
    w.ui("tab.select", json!({ "id": a.0 }))?;
    let personal_tabs = w.urls();
    let personal_history = w.history_urls();
    assert_eq!(personal_history.len(), 2);

    // Into Work: its own tab, its own history.
    w.ui("profile.new", json!({ "name": "Work" }))?;
    let work_tab = w.state().strip.tabs[0].id;
    // Its blank tab has no view until it has a page (P6): the first navigation makes it.
    w.ui("tab.navigate", json!({ "url": "https://work.example/" }))?;
    w.visit(work_tab, "https://work.example/", "Work")?;
    assert_eq!(w.history_urls(), ["https://work.example/"]);
    assert!(w.urls().iter().all(|u| u.contains("work.example")));

    // Back to Personal: the tabs and the history it had, the selected tab with the one view (R1).
    let from = w.web.applied.len();
    let out = w.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert_eq!(out["id"], json!("personal"));
    assert_eq!(w.current(), &ProfileId::personal());
    assert_eq!(w.destroyed_since(from), [work_tab]);
    assert_eq!(w.urls(), personal_tabs);
    assert_eq!(w.history_urls(), personal_history);
    assert_eq!(w.state().strip.tabs.len(), 2);
    assert_eq!(
        w.web.live().len(),
        1,
        "R1: only the selected tab has a view"
    );
    let selected = w.state().strip.selected_tab().ok_or("nothing selected")?;
    assert_eq!(
        selected.url.as_ref().map(SiteUrl::as_str),
        Some("https://a.example/page")
    );
    assert!(selected.life.has_view());
    // Work's history never reached Personal's file, nor Personal's reached Work's.
    assert!(
        !w.host
            .text_of(&ProfileId::personal())
            .contains("work.example")
    );
    assert!(!w.host.text_of(&pid("p2")).contains("a.example"));

    // And forward again: Work's tab and history are what Work had.
    w.ui("profile.switch", json!({ "profile": "p2" }))?;
    assert_eq!(w.urls(), ["https://work.example/"]);
    assert_eq!(w.history_urls(), ["https://work.example/"]);
    assert_eq!(w.web.live().len(), 1);
    Ok(())
}

#[test]
fn the_settings_and_the_registry_are_the_browsers_and_survive_a_switch() -> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    assert!(w.state().settings.flags.spaces, "settings are global");
    assert_eq!(
        w.state().profiles.list().len(),
        2,
        "the registry is carried over"
    );
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert!(w.state().settings.flags.spaces);
    assert_eq!(w.state().profiles.list().len(), 2);
    assert_eq!(w.state().profiles.current(), &ProfileId::personal());
    Ok(())
}

#[test]
fn switching_to_the_current_profile_is_a_no_op_success() -> Res<()> {
    let mut w = Phone::new()?;
    let a = w.open("https://a.example/")?;
    let effects = w.web.applied.len();
    let records = w.host.world.len() + w.host.files.values().map(Vec::len).sum::<usize>();
    let out = w.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert_eq!(out["id"], json!("personal"));
    assert_eq!(
        w.web.applied.len(),
        effects,
        "no effect: nothing is destroyed"
    );
    assert_eq!(
        w.host.world.len() + w.host.files.values().map(Vec::len).sum::<usize>(),
        records,
        "no record"
    );
    assert!(w.switched.is_empty());
    assert!(w.state().strip.get(a).is_some_and(|t| t.life.has_view()));
    // Even with a private tab open.
    w.open("https://p.example/")?;
    w.ui("tab.newPrivate", json!({}))?;
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert!(w.switched.is_empty());
    Ok(())
}

#[test]
fn switching_to_a_profile_that_is_not_there_is_not_found() -> Res<()> {
    let mut w = Phone::new()?;
    w.open("https://a.example/")?;
    let effects = w.web.applied.len();
    let got = w.ui("profile.switch", json!({ "profile": "p9" }));
    assert_eq!(code(got)?, ErrorCode::NotFound);
    assert_eq!(w.web.applied.len(), effects);
    // An id that is no id is a bad param.
    let got = w.ui("profile.switch", json!({ "profile": "../x" }));
    assert_eq!(code(got)?, ErrorCode::BadParams);
    Ok(())
}

#[test]
fn a_private_tab_blocks_a_switch_and_a_new_profile_and_nothing_is_destroyed() -> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    let a = w.open("https://a.example/")?;
    let private = {
        let out = w.ui("tab.newPrivate", json!({}))?;
        serde_json::from_value::<TabId>(out["id"].clone())?
    };
    let effects = w.web.applied.len();
    let records = w.host.world.len();
    for (id, params) in [
        ("profile.switch", json!({ "profile": "p2" })),
        ("profile.new", json!({ "name": "Another" })),
    ] {
        let got = w.ui(id, params);
        assert_eq!(
            message(got)?,
            emblem_engine::cmds::CLOSE_PRIVATE_FIRST,
            "{id}"
        );
    }
    assert_eq!(
        w.web.applied.len(),
        effects,
        "nothing was destroyed or switched"
    );
    assert_eq!(
        w.host.world.len(),
        records,
        "no record: the registry did not change"
    );
    assert_eq!(w.current(), &ProfileId::personal());
    assert_eq!(w.state().profiles.list().len(), 2);
    assert!(w.state().strip.get(a).is_some_and(|t| t.life.has_view()));
    // The refusal is an `Unavailable`, which the window shows as the notice.
    let got = w.ui("profile.switch", json!({ "profile": "p2" }));
    assert_eq!(code(got)?, ErrorCode::Unavailable);

    // Closed, the switch works.
    w.ui("tab.close", json!({ "id": private.0 }))?;
    w.ui("profile.switch", json!({ "profile": "p2" }))?;
    assert_eq!(w.current(), &pid("p2"));
    Ok(())
}

#[test]
fn what_a_tab_waited_for_is_answered_when_its_profile_goes() -> Res<()> {
    let mut w = Phone::new()?;
    let a = w.open("https://a.example/")?;
    // `tab.wait` on a tab that is loading: pending until it has loaded.
    let reply = match w.exec(
        "tab.wait",
        json!({ "id": a.0, "timeout_ms": 60_000 }),
        Call::script(),
    )? {
        Outcome::Pending(r) => r,
        Outcome::Ready(_) => return Err("the tab should still be loading".into()),
    };
    w.ui("profile.new", json!({ "name": "Work" }))?;
    let answers: Vec<_> = w.host.replies.iter().filter(|(r, _)| *r == reply).collect();
    assert_eq!(answers.len(), 1);
    assert_eq!(
        answers[0].1.as_ref().err().map(|e| e.code),
        Some(ErrorCode::Unavailable)
    );
    Ok(())
}

// ---- rename ------------------------------------------------------------------------------------

#[test]
fn rename_changes_the_name_of_the_current_profile_or_the_one_named() -> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    // No `profile`: the current one.
    let out = w.ui("profile.rename", json!({ "name": "  Office " }))?;
    assert_eq!(out, json!({ "id": "p2", "name": "Office" }));
    assert_eq!(
        w.state().profiles.get(&pid("p2")).map(|p| &*p.name),
        Some("Office")
    );
    // Another profile, by id; Personal can be renamed too.
    let out = w.ui(
        "profile.rename",
        json!({ "profile": "personal", "name": "Me" }),
    )?;
    assert_eq!(out["name"], json!("Me"));
    assert_eq!(w.state().profiles.list()[0].name, "Me");
    // It is the registry that changed, and it is in the world's file.
    let last = w
        .host
        .world
        .iter()
        .rev()
        .find_map(|r| match r {
            Record::Profiles(doc) => Some(doc.clone()),
            _ => None,
        })
        .ok_or("no registry record")?;
    assert_eq!(last.list[0].name, "Me");
    assert_eq!(last.list[1].name, "Office");
    // No tab was touched and no view destroyed (the new profile's blank tab has none to lose).
    assert!(w.web.live().is_empty());
    assert_eq!(w.switched, [pid("p2")], "only the first switch");
    // Bad names and missing profiles.
    assert_eq!(
        code(w.ui("profile.rename", json!({ "name": " " })))?,
        ErrorCode::BadParams
    );
    assert_eq!(
        code(w.ui("profile.rename", json!({ "profile": "p9", "name": "X" })))?,
        ErrorCode::NotFound
    );
    Ok(())
}

// ---- delete ------------------------------------------------------------------------------------

#[test]
fn deleting_the_current_profile_switches_to_personal_first_and_then_deletes() -> Res<()> {
    let mut w = Phone::new()?;
    let a = w.open("https://a.example/")?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    let work_tab = w.state().strip.tabs[0].id;
    // Its blank tab has no view until it has a page (P6): the first navigation makes it, so the
    // delete has a view to destroy first.
    w.ui("tab.navigate", json!({ "url": "https://work.example/" }))?;
    let from = w.web.applied.len();

    let out = w.ui("profile.delete", json!({}))?;

    assert_eq!(out["id"], json!("p2"));
    assert_eq!(w.current(), &ProfileId::personal());
    assert_eq!(w.state().profiles.list().len(), 1);
    assert!(w.state().profiles.get(&pid("p2")).is_none());
    // The order the app sees: destroy, then switch to Personal, then delete.
    let kinds: Vec<&str> = w.web.applied[from..]
        .iter()
        .filter_map(|e| match e {
            Effect::DestroyView { .. } => Some("destroy"),
            Effect::SwitchProfile { .. } => Some("switch"),
            Effect::DeleteProfile { .. } => Some("delete"),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["destroy", "switch", "delete"]);
    assert_eq!(w.destroyed_since(from), [work_tab]);
    assert_eq!(w.switched.last(), Some(&ProfileId::personal()));
    assert_eq!(w.deleted, [pid("p2")]);
    // Personal's tab is back, with the one view.
    assert!(
        w.state().strip.get(a).is_none(),
        "ids are new after a restore"
    );
    assert_eq!(w.urls(), ["https://a.example/"]);
    assert_eq!(w.web.live().len(), 1);
    Ok(())
}

#[test]
fn deleting_another_profile_touches_no_view_and_does_not_switch() -> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    let a = w.open("https://a.example/")?;
    // A private tab here is nothing to the other profile: the delete is allowed.
    w.ui("tab.newPrivate", json!({}))?;
    let from = w.web.applied.len();
    let switches = w.switched.len();

    w.ui("profile.delete", json!({ "profile": "p2" }))?;

    assert_eq!(w.switched.len(), switches);
    assert_eq!(w.deleted, [pid("p2")]);
    assert!(w.destroyed_since(from).is_empty());
    assert_eq!(w.current(), &ProfileId::personal());
    assert!(w.state().strip.get(a).is_some_and(|t| t.life.has_view()));
    Ok(())
}

#[test]
fn deleting_the_current_profile_needs_the_private_tabs_closed_first() -> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    w.ui("tab.newPrivate", json!({}))?;
    let effects = w.web.applied.len();
    let got = w.ui("profile.delete", json!({}));
    assert_eq!(message(got)?, emblem_engine::cmds::CLOSE_PRIVATE_FIRST);
    assert_eq!(w.web.applied.len(), effects);
    assert_eq!(w.state().profiles.list().len(), 2);
    Ok(())
}

#[test]
fn personal_cannot_be_deleted() -> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    let effects = w.web.applied.len();
    let records = w.host.world.len();
    let got = w.ui("profile.delete", json!({ "profile": "personal" }));
    assert_eq!(code(got)?, ErrorCode::Unavailable);
    // From Personal itself, with no param.
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    let effects_after_switch = w.web.applied.len();
    assert!(effects_after_switch > effects);
    let got = w.ui("profile.delete", json!({}));
    assert_eq!(code(got)?, ErrorCode::Unavailable);
    assert_eq!(w.web.applied.len(), effects_after_switch);
    assert!(w.host.world.len() >= records);
    assert!(w.deleted.is_empty());
    assert_eq!(w.state().profiles.list().len(), 2);
    Ok(())
}

#[test]
fn a_profile_that_is_not_there_cannot_be_deleted() -> Res<()> {
    let mut w = Phone::new()?;
    let got = w.ui("profile.delete", json!({ "profile": "p9" }));
    assert_eq!(code(got)?, ErrorCode::NotFound);
    assert!(w.deleted.is_empty());
    Ok(())
}

#[test]
fn a_script_on_a_real_world_may_not_delete_a_profile_but_a_test_world_may() -> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    // On a real world, the window deletes and a script cannot.
    let got = w.script("profile.delete", json!({ "profile": "p2" }));
    assert_eq!(code(got)?, ErrorCode::Unavailable);
    assert!(w.deleted.is_empty());
    assert!(w.state().profiles.get(&pid("p2")).is_some());
    // A script may make, rename and switch.
    let made = w.script("profile.new", json!({ "name": "Scripted" }))?;
    assert_eq!(made["id"], json!("p3"));
    w.script("profile.rename", json!({ "name": "Scripted too" }))?;
    w.script("profile.switch", json!({ "profile": "p2" }))?;
    assert_eq!(w.current(), &pid("p2"));

    // A test world lets a script delete (R9: nothing real is there to lose).
    let mut t = Phone::with_state(BrowserState {
        settings: spaces_on(),
        world_is_test: true,
        ..BrowserState::default()
    })?;
    t.ui("profile.new", json!({ "name": "Work" }))?;
    t.script("profile.switch", json!({ "profile": "personal" }))?;
    t.script("profile.delete", json!({ "profile": "p2" }))?;
    assert_eq!(t.deleted, [pid("p2")]);
    Ok(())
}

// ---- privacy -----------------------------------------------------------------------------------

#[test]
fn a_private_tab_in_each_of_two_profiles_leaves_no_trace_in_any_record() -> Res<()> {
    let mut w = Phone::new()?;
    // A private tab in Personal that is closed before the switch (a switch needs none open).
    w.open("https://normal-a.example/")?;
    let private = {
        let out = w.ui(
            "tab.new",
            json!({ "url": "https://secret-one.example/path", "private": true }),
        )?;
        serde_json::from_value::<TabId>(out["id"].clone())?
    };
    w.visit(private, "https://secret-one.example/more", "Secret one")?;
    w.ui("tab.close", json!({ "id": private.0 }))?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    let private = {
        let out = w.ui(
            "tab.new",
            json!({ "url": "https://secret-two.example/path", "private": true }),
        )?;
        serde_json::from_value::<TabId>(out["id"].clone())?
    };
    w.visit(private, "https://secret-two.example/more", "Secret two")?;
    w.ui("tab.close", json!({ "id": private.0 }))?;
    w.ui("profile.switch", json!({ "profile": "personal" }))?;

    for profile in [ProfileId::personal(), pid("p2")] {
        let text = w.host.text_of(&profile);
        assert!(!text.contains("secret-one"), "{profile}: {text}");
        assert!(!text.contains("secret-two"), "{profile}: {text}");
        assert!(!text.contains("Secret"), "{profile}");
    }
    assert!(w.history_urls().iter().all(|u| !u.contains("secret")));
    Ok(())
}

#[test]
fn the_effects_of_a_switch_name_no_tab_the_new_profile_has() -> Res<()> {
    // The views destroyed are the leaving profile's tabs, and the restore makes the new one's:
    // no `CreateView` or `RestoreView` for a tab id that was just destroyed.
    let mut w = Phone::new()?;
    let a = w.open("https://a.example/")?;
    let b = w.open("https://b.example/")?;
    let from = w.web.applied.len();
    w.ui("profile.new", json!({ "name": "Work" }))?;
    for effect in &w.web.applied[from..] {
        if let Effect::CreateView { tab, .. } | Effect::RestoreView { tab } = effect {
            assert!(![a, b].contains(tab), "{effect:?}");
        }
    }
    Ok(())
}

// ---- downloads across a switch (P5 W3) -------------------------------------------------------------

/// The testkit's fake page that also remembers the download ids it was told to number from (the
/// fake itself ignores `seed_download_ids`, as every web engine does by default).
struct Seeded {
    page: FakeWeb,
    seeds: Vec<u64>,
}

impl WebEngine for Seeded {
    fn capabilities(&self) -> Capabilities {
        self.page.capabilities()
    }

    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
        self.page.apply(e)
    }

    fn seed_download_ids(&mut self, next: u64) {
        self.seeds.push(next);
    }
}

fn entry(name: &str, state: emblem_domain::DownloadState) -> emblem_domain::DownloadEntry {
    emblem_domain::DownloadEntry {
        name: name.to_owned(),
        from: None,
        path: format!("/d/{name}"),
        at: emblem_primitives::Millis(1),
        state,
        done: 0,
        total: None,
        private: false,
        no_pause: false,
        held: None,
    }
}

#[test]
fn installing_a_state_tells_the_web_engine_to_number_new_downloads_after_the_largest_it_holds()
-> Res<()> {
    use emblem_domain::DownloadState::{Finished, Running};
    let clock = Arc::new(FakeClock::new(1_000));
    let mut engine = Engine::new(
        Registry::build(cmds::all())?,
        BrowserState::default(),
        clock,
    );
    let mut web = Seeded {
        page: FakeWeb::new(),
        seeds: Vec::new(),
    };
    let mut host = Routed::default();
    let rows = |ids: &[u64]| -> BTreeMap<DownloadId, emblem_domain::DownloadEntry> {
        ids.iter()
            .map(|n| (DownloadId(*n), entry(&format!("f{n}"), Finished)))
            .collect()
    };
    let profile = emblem_domain::Profile {
        id: pid("p2"),
        name: "Work".to_owned(),
    };
    // The profile the person goes to has downloads 4, 9 and 7: the next one is 10, whatever the
    // launch profile's counter was.
    let parts = ProfileParts {
        downloads: rows(&[4, 9, 7]),
        ..ProfileParts::empty(&profile)
    };
    engine.install_state(|old| old.enter_profile(parts), &mut web, &mut host);
    assert_eq!(web.seeds, [10]);
    // A profile with none starts at 1.
    let parts = ProfileParts::empty(&profile);
    engine.install_state(|old| old.enter_profile(parts), &mut web, &mut host);
    assert_eq!(web.seeds, [10, 1]);
    // A row that is still running counts like any other.
    let parts = ProfileParts {
        downloads: BTreeMap::from([(DownloadId(41), entry("big", Running))]),
        ..ProfileParts::empty(&profile)
    };
    engine.install_state(|old| old.enter_profile(parts), &mut web, &mut host);
    assert_eq!(web.seeds, [10, 1, 42]);
    Ok(())
}

/// A download of `tab` the web engine started, as the page side reports it.
fn start_download(w: &mut Phone, tab: TabId, id: u64) -> Res<()> {
    w.web_event(WebEvent::DownloadStarted {
        tab,
        id: DownloadId(id),
        url: Some(url("https://files.example/big.bin")?),
        name: format!("big{id}.bin"),
        path: format!("/d/big{id}.bin"),
        no_pause: false,
    })?;
    Ok(())
}

fn cancelled(w: &Phone, from: usize) -> Vec<DownloadId> {
    w.web.applied[from..]
        .iter()
        .filter_map(|e| match e {
            Effect::CancelDownload { id } => Some(*id),
            _ => None,
        })
        .collect()
}

#[test]
fn a_switch_cancels_the_running_downloads_of_the_profile_it_leaves_and_says_how_many() -> Res<()> {
    let mut w = Phone::new()?;
    let a = w.open("https://a.example/")?;
    start_download(&mut w, a, 1)?;
    start_download(&mut w, a, 2)?;
    start_download(&mut w, a, 3)?;
    // 1 runs, 2 is paused, 3 is over.
    w.ui("download.pause", json!({ "id": 2 }))?;
    w.web_event(WebEvent::DownloadFinished { id: DownloadId(3) })?;
    let from = w.web.applied.len();

    let answer = w.ui("profile.switch", json!({ "profile": "p2" }));
    // (p2 is not there yet: nothing was cancelled by a refused switch.)
    assert_eq!(code(answer)?, ErrorCode::NotFound);
    assert!(cancelled(&w, from).is_empty());

    let made = w.ui("profile.new", json!({ "name": "Work" }))?;
    assert_eq!(made["downloadsStopped"], 2, "the running and the paused");
    assert_eq!(cancelled(&w, from), [DownloadId(1), DownloadId(2)]);
    // The leaving profile's file says they were cancelled (the row was written before the switch).
    let rows: Vec<_> = w
        .host
        .files
        .get(&ProfileId::personal())
        .into_iter()
        .flatten()
        .filter_map(|r| match r {
            Record::Download {
                id, entry: Some(e), ..
            } => Some((id.0, e.state)),
            _ => None,
        })
        .collect();
    let last = |n: u64| rows.iter().rev().find(|(id, _)| *id == n).map(|(_, s)| *s);
    assert_eq!(last(1), Some(emblem_domain::DownloadState::Cancelled));
    assert_eq!(last(2), Some(emblem_domain::DownloadState::Cancelled));
    assert_eq!(last(3), Some(emblem_domain::DownloadState::Finished));
    // The new profile has none of them.
    assert!(w.state().downloads.entries.is_empty());
    Ok(())
}

#[test]
fn a_switch_with_no_download_running_says_nothing_about_downloads() -> Res<()> {
    let mut w = Phone::new()?;
    let a = w.open("https://a.example/")?;
    start_download(&mut w, a, 1)?;
    w.web_event(WebEvent::DownloadFinished { id: DownloadId(1) })?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    let from = w.web.applied.len();
    let back = w.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert!(back.get("downloadsStopped").is_none(), "{back}");
    assert!(cancelled(&w, from).is_empty());
    // The current profile is a no-op success and stops nothing either.
    let t = w.state().strip.tabs[0].id;
    start_download(&mut w, t, 5)?;
    let from = w.web.applied.len();
    let same = w.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert!(same.get("downloadsStopped").is_none());
    assert!(cancelled(&w, from).is_empty());
    assert!(
        w.state().downloads.entries[&DownloadId(5)].state.is_live(),
        "still running"
    );
    Ok(())
}

#[test]
fn deleting_the_current_profile_stops_its_downloads_but_deleting_another_does_not() -> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    let t = w.state().strip.tabs[0].id;
    start_download(&mut w, t, 1)?;
    let from = w.web.applied.len();
    let out = w.ui("profile.delete", json!({}))?;
    assert_eq!(out["downloadsStopped"], 1);
    assert_eq!(cancelled(&w, from), [DownloadId(1)]);

    // In Personal, a running download is not touched by deleting a profile that is not current.
    w.ui("profile.new", json!({ "name": "School" }))?;
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    let t = w.state().strip.tabs[0].id;
    start_download(&mut w, t, 7)?;
    let from = w.web.applied.len();
    let out = w.ui("profile.delete", json!({ "profile": "p3" }))?;
    assert!(out.get("downloadsStopped").is_none());
    assert!(cancelled(&w, from).is_empty());
    assert!(w.state().downloads.entries[&DownloadId(7)].state.is_live());
    Ok(())
}

// ---- the flag turned off inside another profile (P5 F1) --------------------------------------------

fn spaces_flag(w: &mut Phone, on: bool) -> Result<Value, EngineError> {
    w.ui(
        "settings.set",
        json!({ "key": "flags.spaces", "value": on }),
    )
}

#[test]
fn turning_the_flag_off_inside_another_profile_goes_back_to_personal_the_way_a_switch_does()
-> Res<()> {
    let mut w = Phone::new()?;
    w.open("https://personal.example/")?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    let work_tab = w.state().strip.tabs[0].id;
    let t = w.open("https://work.example/")?;
    w.visit(t, "https://work.example/", "Work page")?;
    // A running download of the profile that is left stops with it.
    start_download(&mut w, t, 1)?;
    let from = w.web.applied.len();
    let records = w.host.world.len();

    spaces_flag(&mut w, false)?;

    assert_eq!(w.current(), &ProfileId::personal(), "Personal is current");
    assert!(!w.state().settings.flags.spaces);
    assert_eq!(w.switched, [pid("p2"), ProfileId::personal()]);
    assert_eq!(w.urls(), ["https://personal.example/"]);
    assert!(w.history_urls().is_empty(), "p2's history is not in sight");
    assert_eq!(w.web.live().len(), 1, "R1: one view");
    // The views of the profile that was left went, without a picture.
    let mut gone = w.destroyed_since(from);
    gone.sort();
    // (Work's first tab is blank, so it had no view to lose: P6.)
    assert!(gone.contains(&t) && !gone.contains(&work_tab), "{gone:?}");
    // The download stopped and its row says so, in the file of the profile that was left.
    assert!(
        w.host
            .files
            .get(&pid("p2"))
            .into_iter()
            .flatten()
            .any(|r| matches!(
                r,
                Record::Download { id, entry: Some(e), .. }
                    if *id == DownloadId(1) && e.state == emblem_domain::DownloadState::Cancelled
            ))
    );
    // The registry says Personal is current, in the world's file.
    let registry = w.host.world[records..]
        .iter()
        .rev()
        .find_map(|r| match r {
            Record::Profiles(doc) => Some(doc.clone()),
            _ => None,
        })
        .ok_or("the registry was not written")?;
    assert_eq!(registry.current, ProfileId::personal());
    assert_eq!(registry.list.len(), 2, "Work is still in the list");
    // With the flag off the profile commands say so.
    let got = w.ui("profile.switch", json!({ "profile": "p2" }));
    assert_eq!(code(got)?, ErrorCode::Unavailable);
    Ok(())
}

#[test]
fn turning_the_flag_off_inside_another_profile_with_a_private_tab_open_is_refused_and_the_flag_stays_on()
-> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    w.ui("tab.newPrivate", json!({}))?;
    let effects = w.web.applied.len();
    let records = w.host.world.len();

    let got = spaces_flag(&mut w, false);

    assert_eq!(message(got)?, emblem_engine::cmds::CLOSE_PRIVATE_FIRST);
    assert!(w.state().settings.flags.spaces, "the flag was not changed");
    assert_eq!(w.current(), &pid("p2"));
    assert_eq!(w.web.applied.len(), effects, "nothing was destroyed");
    assert_eq!(w.host.world.len(), records, "nothing was written");

    // Closed, the same change is made.
    let private = w
        .state()
        .strip
        .tabs
        .iter()
        .find(|t| t.private)
        .map(|t| t.id)
        .ok_or("no private tab")?;
    w.ui("tab.close", json!({ "id": private.0 }))?;
    spaces_flag(&mut w, false)?;
    assert_eq!(w.current(), &ProfileId::personal());
    Ok(())
}

#[test]
fn a_private_tab_in_a_parked_space_of_the_profile_also_stops_the_flag_from_going_off() -> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    w.ui("tab.newPrivate", json!({}))?;
    w.ui("space.new", json!({}))?;
    let got = spaces_flag(&mut w, false);
    assert_eq!(message(got)?, emblem_engine::cmds::CLOSE_PRIVATE_FIRST);
    assert!(w.state().settings.flags.spaces);
    Ok(())
}

#[test]
fn turning_the_flag_on_again_moves_nothing_and_turning_it_off_in_personal_switches_nothing()
-> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    spaces_flag(&mut w, false)?;
    assert_eq!(w.current(), &ProfileId::personal());
    let switches = w.switched.len();
    let effects = w.web.applied.len();

    // On again: the person stays in Personal.
    spaces_flag(&mut w, true)?;
    assert_eq!(w.current(), &ProfileId::personal());
    assert_eq!(w.switched.len(), switches);
    assert_eq!(w.web.applied.len(), effects, "no view was touched");

    // Off in Personal: no profile to leave, so nothing is switched or destroyed.
    spaces_flag(&mut w, false)?;
    assert_eq!(w.switched.len(), switches);
    assert!(
        w.web.applied[effects..]
            .iter()
            .all(|e| !matches!(e, Effect::SwitchProfile { .. } | Effect::DestroyView { .. })),
        "{:?}",
        &w.web.applied[effects..]
    );
    Ok(())
}

// ---- a switch frees what sleeping tabs kept (P5 F1) ----------------------------------------------

/// Tab `keep` is on screen and `sleeper` has been put to sleep by memory pressure, with its picture
/// kept (`naps`).
fn put_to_sleep(w: &mut Phone, sleeper: &str, keep: &str) -> Res<TabId> {
    let sleeper = w.open(sleeper)?;
    w.open(keep)?;
    w.exec(
        "tabs.memoryPressure",
        json!({ "level": "critical" }),
        Call::internal(),
    )?;
    assert!(
        w.state()
            .strip
            .get(sleeper)
            .is_some_and(|t| t.life == emblem_domain::Life::Sleeping),
        "the setup: the tab sleeps"
    );
    assert!(w.web.naps.contains_key(&sleeper), "the setup: it has a nap");
    Ok(sleeper)
}

#[test]
fn a_switch_frees_the_pictures_and_back_forward_lists_of_sleeping_tabs() -> Res<()> {
    let mut w = Phone::new()?;
    put_to_sleep(&mut w, "https://sleeper.example/", "https://shown.example/")?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    assert!(
        w.web.naps.is_empty(),
        "no nap of the profile that was left is kept: {:?}",
        w.web.naps
    );
    // Sleeping tabs of the profile just entered, then back: the same.
    put_to_sleep(
        &mut w,
        "https://work-sleeper.example/",
        "https://work.example/",
    )?;
    w.ui("profile.switch", json!({ "profile": "personal" }))?;
    assert!(w.web.naps.is_empty(), "{:?}", w.web.naps);
    Ok(())
}

#[test]
fn a_sleeping_tab_in_a_parked_space_is_freed_by_a_switch_too() -> Res<()> {
    let mut w = Phone::new()?;
    let pin = w.open("https://pin.example/")?;
    w.ui("tab.pin", json!({ "id": pin.0, "pinned": true }))?;
    // Leaving the space puts the pin to sleep at once, with its picture.
    w.ui("space.new", json!({}))?;
    assert!(
        w.web.naps.contains_key(&pin),
        "the setup: the pin has a nap"
    );
    w.ui("profile.new", json!({ "name": "Work" }))?;
    assert!(w.web.naps.is_empty(), "{:?}", w.web.naps);
    Ok(())
}

#[test]
fn deleting_the_current_profile_frees_the_naps_of_its_sleeping_tabs() -> Res<()> {
    let mut w = Phone::new()?;
    w.ui("profile.new", json!({ "name": "Work" }))?;
    put_to_sleep(&mut w, "https://sleeper.example/", "https://shown.example/")?;
    w.ui("profile.delete", json!({}))?;
    assert!(w.web.naps.is_empty(), "{:?}", w.web.naps);
    assert_eq!(w.deleted, [pid("p2")]);
    Ok(())
}
