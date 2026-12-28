//! `data.clear` (#8): which stores it names, that it answers only when the web engine is done, and
//! that nobody but the window can run it. Through `Engine::execute` with the real registry and the
//! fakes of `emblem-testkit`; what WebKit then clears is `emblem-web-wk`'s `tests/wk/clear_data.rs`.

use std::error::Error;
use std::sync::Arc;

use emblem_blueprint::{Flags, Settings};
use emblem_domain::{BrowserState, Profile, Profiles, Space, Spaces};
use emblem_engine::agent_access::{AgentGrant, AgentMode};
use emblem_engine::cmds::CLEAR_BACKSTOP_MS;
use emblem_engine::{Call, Effect, Engine, EngineError, Outcome, Registry, WebEvent, cmds};
use emblem_primitives::{ErrorCode, Millis, ProfileId, ReplyId, SpaceId, StoreKey};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const NOW: u64 = 100 * 24 * 60 * 60 * 1000;
const HOUR: u64 = 60 * 60 * 1000;

struct W {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
}

fn space(id: u64, shares_sign_ins: bool, agent: bool) -> Space {
    Space {
        id: SpaceId::from_raw(id),
        name: format!("Space {id}"),
        icon: "\u{1F3E0}".to_owned(),
        shares_sign_ins,
        accent: 0,
        agent,
        new_tab: None,
    }
}

impl W {
    /// Four spaces, none with a tab: two share the profile's sign-ins, one is signed out and one is
    /// the Agent Space.
    fn new(profile: &str, can_clear: bool) -> Res<W> {
        let current = ProfileId::parse(profile)?;
        let list = ["personal", "p2"]
            .map(|id| {
                Ok::<_, Box<dyn Error>>(Profile {
                    id: ProfileId::parse(id)?,
                    name: id.to_owned(),
                })
            })
            .into_iter()
            .collect::<Res<Vec<_>>>()?;
        let state = BrowserState {
            can_clear_site_data: can_clear,
            settings: Settings {
                flags: Flags {
                    spaces: true,
                    ..Flags::default()
                },
                ..Settings::default()
            },
            profiles: Profiles::from_parts(list, current),
            spaces: Spaces::from_parts(
                vec![
                    space(1, true, false),
                    space(2, true, false),
                    space(3, false, false),
                    space(4, false, true),
                ],
                SpaceId::FIRST,
            ),
            ..BrowserState::default()
        };
        let clock = Arc::new(FakeClock::new(NOW));
        Ok(W {
            engine: Engine::new(Registry::build(cmds::all())?, state, clock),
            web: FakeWeb::new(),
            host: FakeHost::new(),
        })
    }

    fn run(&mut self, params: Value, call: Call) -> Result<Outcome<Value>, EngineError> {
        self.engine
            .execute("data.clear", params, call, &mut self.web, &mut self.host)
    }

    fn refused(&mut self, params: Value, call: Call) -> Res<ErrorCode> {
        match self.run(params, call) {
            Err(e) => Ok(e.code),
            Ok(done) => Err(format!("it ran: {done:?}").into()),
        }
    }

    fn pending(&mut self, params: Value) -> Res<ReplyId> {
        match self.run(params, Call::ui())? {
            Outcome::Pending(reply) => Ok(reply),
            Outcome::Ready(v) => Err(format!("answered at once: {v}").into()),
        }
    }

    fn event(&mut self, event: WebEvent) {
        let done = self
            .engine
            .on_web_event(event, &mut self.web, &mut self.host);
        assert!(done.is_ok(), "{done:?}");
    }

    fn asked(&self) -> Vec<&Effect> {
        self.web
            .applied
            .iter()
            .filter(|e| matches!(e, Effect::ClearData { .. }))
            .collect()
    }
}

#[test]
fn every_store_of_the_profile_is_named_with_or_without_a_tab() -> Res<()> {
    for (profile, shared) in [
        ("personal", StoreKey::World),
        ("p2", StoreKey::Profile(ProfileId::parse("p2")?)),
    ] {
        let mut w = W::new(profile, true)?;
        let reply = w.pending(json!({ "range": "hour", "cookies": true }))?;
        let own = |n| -> Res<StoreKey> {
            Ok(StoreKey::Space(
                ProfileId::parse(profile)?,
                SpaceId::from_raw(n),
            ))
        };
        let want = Effect::ClearData {
            stores: vec![shared, own(3)?, own(4)?],
            cookies: true,
            cache: false,
            since: Millis(NOW - HOUR),
            reply,
        };
        assert_eq!(w.asked(), [&want]);
        assert!(w.web.applied.contains(&Effect::Timer {
            after_ms: CLEAR_BACKSTOP_MS,
            reply
        }));
    }
    Ok(())
}

#[test]
fn it_answers_when_the_web_engine_is_done_and_not_before() -> Res<()> {
    let all = json!({ "range": "all", "cookies": true, "cache": true });
    let mut w = W::new("personal", true)?;
    let reply = w.pending(all.clone())?;
    assert!(matches!(
        w.asked()[..],
        [Effect::ClearData {
            cookies: true,
            cache: true,
            since: Millis(0),
            ..
        }]
    ));
    assert!(w.host.replies.is_empty(), "{:?}", w.host.replies);
    let done = |reply, value| WebEvent::DataCleared { reply, value };
    w.event(done(reply, Ok(())));
    w.event(done(reply, Err("late".to_owned())));
    w.event(WebEvent::TimerFired { reply });
    assert_eq!(w.host.replies, [(reply, Ok(Value::Null))]);

    // A store that could not be had, and a web engine that never answers.
    let failed = w.pending(all.clone())?;
    w.event(done(failed, Err("no store".to_owned())));
    let silent = w.pending(all)?;
    w.event(WebEvent::TimerFired { reply: silent });
    let codes: Vec<_> = w.host.replies[1..]
        .iter()
        .map(|(reply, answer)| (*reply, answer.as_ref().err().map(|e| e.code)))
        .collect();
    assert_eq!(
        codes,
        [
            (failed, Some(ErrorCode::WebEngine)),
            (silent, Some(ErrorCode::Timeout))
        ]
    );
    Ok(())
}

#[test]
fn only_the_window_can_run_it_and_only_with_something_to_clear() -> Res<()> {
    let all = json!({ "range": "all", "cookies": true, "cache": true });
    let mut w = W::new("personal", true)?;
    let agent = Call::script_for_agent(AgentGrant::approved(1, AgentMode::Dev));
    assert_eq!(
        w.refused(all.clone(), Call::script())?,
        ErrorCode::SurfaceDenied
    );
    assert_eq!(w.refused(all.clone(), agent)?, ErrorCode::SurfaceDenied);
    assert_eq!(
        w.refused(json!({ "range": "all" }), Call::ui())?,
        ErrorCode::BadParams
    );
    assert_eq!(
        w.refused(json!({ "range": "week", "cache": true }), Call::ui())?,
        ErrorCode::BadParams
    );
    // Windows, until it is built there (G-17).
    let mut without = W::new("personal", false)?;
    assert_eq!(without.refused(all, Call::ui())?, ErrorCode::Unavailable);
    assert!(w.asked().is_empty() && without.asked().is_empty());
    Ok(())
}
