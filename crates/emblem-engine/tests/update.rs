//! The signed updater (F15) through `Engine::execute` and `Engine::on_web_event`, with the real
//! registry and the fakes of `emblem-testkit`. The fake web engine plays the app's network bridge:
//! it records the effects (`UpdateFetchFeed`, `UpdateStage`, `Timer`) and the test sends back what
//! the app would (`WebEvent::UpdateFeed`, `UpdateStaged`, `UpdateFailed`, `TimerFired`), with feeds
//! signed by a throwaway key made in memory (R3).
//!
//! What is pinned here: off means nothing at all (`no_feed_means_no_requests`); every bad feed is
//! refused and never offered (`bad_update_rejected`, the plan's Review Focus 5 at the engine's
//! level); the pending commands, their timers and the stale-answer guards; `auto_update`; the
//! surfaces; and that no command restarts anything.

use std::error::Error;
use std::sync::Arc;

use emblem_blueprint::{Flags, Settings};
use emblem_domain::BrowserState;
use emblem_domain::update::{
    OsVersion, Running, UpdateConfig, UpdateFailure, UpdateRuntime, UpdateState, UpdateStep,
};
use emblem_engine::{
    Call, Effect, Engine, EngineError, Outcome, Registry, Surface, WebEvent, cmds,
};
use emblem_primitives::{ErrorCode, ReplyId};
use emblem_testkit::{FakeClock, FakeHost, FakeWeb, TestSigner};
use serde_json::{Value, json};

type Res<T> = Result<T, Box<dyn Error>>;

const FEED: &str = "https://updates.emblem.test/appcast.json";
const ARCHIVE: &str = "https://updates.emblem.test/Emblem-0.1.1.zip";

struct U {
    engine: Engine,
    web: FakeWeb,
    host: FakeHost,
    signer: TestSigner,
}

fn running() -> Running {
    Running {
        version: "0.1.0".to_owned(),
        build: 1_000,
        os: OsVersion::parse("15.2").unwrap_or(OsVersion {
            major: 15,
            minor: 2,
            patch: 0,
        }),
    }
}

impl U {
    /// Updates on: a feed and a key, build 1000 running, `auto_update` as given.
    fn on(auto_update: bool, world_is_test: bool) -> Res<U> {
        let signer = TestSigner::generate()?;
        let config = UpdateConfig::new(FEED, signer.public_key(), false)?;
        let state = BrowserState {
            world_is_test,
            settings: Settings {
                flags: Flags {
                    auto_update,
                    ..Flags::default()
                },
                ..Settings::default()
            },
            update: UpdateRuntime {
                running: running(),
                config,
                ..UpdateRuntime::default()
            },
            ..BrowserState::default()
        };
        U::with(state, signer)
    }

    /// Updates on, but the folder the app is in cannot be written (`apply_here` false): a standard
    /// account in `/Applications`, a translocated copy.
    fn unwritable(auto_update: bool) -> Res<U> {
        let mut u = U::on(auto_update, false)?;
        let mut state = u.engine.snapshot().clone();
        state.update.apply_here = false;
        u.engine = Engine::new(
            Registry::build(cmds::all())?,
            state,
            Arc::new(FakeClock::new(1_000)),
        );
        Ok(u)
    }

    /// The build as it ships: no feed, no key.
    fn off() -> Res<U> {
        let state = BrowserState {
            update: UpdateRuntime {
                running: running(),
                ..UpdateRuntime::default()
            },
            ..BrowserState::default()
        };
        U::with(state, TestSigner::generate()?)
    }

    fn with(state: BrowserState, signer: TestSigner) -> Res<U> {
        Ok(U {
            engine: Engine::new(
                Registry::build(cmds::all())?,
                state,
                Arc::new(FakeClock::new(1_000)),
            ),
            web: FakeWeb::new(),
            host: FakeHost::new(),
            signer,
        })
    }

    fn state(&self) -> &UpdateState {
        &self.engine.snapshot().update.state
    }

    fn busy(&self) -> bool {
        self.engine.snapshot().update.busy
    }

    fn exec(&mut self, id: &str, call: Call) -> Result<Outcome<Value>, EngineError> {
        self.engine
            .execute(id, json!({}), call, &mut self.web, &mut self.host)
    }

    fn pending(&mut self, id: &str, call: Call) -> Res<ReplyId> {
        match self.exec(id, call)? {
            Outcome::Pending(reply) => Ok(reply),
            Outcome::Ready(v) => Err(format!("{id}: expected Pending, got Ready({v})").into()),
        }
    }

    fn event(&mut self, e: WebEvent) -> Result<(), EngineError> {
        self.engine.on_web_event(e, &mut self.web, &mut self.host)
    }

    /// The effects the web engine got, since `from`.
    fn effects(&self, from: usize) -> &[Effect] {
        self.web.applied.get(from..).unwrap_or_default()
    }

    fn timers(&self) -> Vec<(u64, ReplyId)> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::Timer { after_ms, reply } => Some((*after_ms, *reply)),
                _ => None,
            })
            .collect()
    }

    fn fetches(&self) -> Vec<ReplyId> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::UpdateFetchFeed { reply, .. } => Some(*reply),
                _ => None,
            })
            .collect()
    }

    fn stages(&self) -> Vec<(ReplyId, u32, bool)> {
        self.web
            .applied
            .iter()
            .filter_map(|e| match e {
                Effect::UpdateStage { reply, offer, auto } => Some((*reply, offer.build, *auto)),
                _ => None,
            })
            .collect()
    }

    /// A signed feed naming `build`, with the given fields changed by `tweak`.
    fn feed(&self, build: u64, tweak: impl FnOnce(&mut Value)) -> Res<(String, String)> {
        let mut feed = json!({
            "version": "0.1.1",
            "build": build,
            "url": ARCHIVE,
            "sha256": "ab".repeat(32),
            "min_os": "14.0",
            "notes": "Fixes things.",
        });
        tweak(&mut feed);
        let text = feed.to_string();
        let sig = self.signer.sign(text.as_bytes())?;
        Ok((text, sig))
    }

    fn answer_feed(&mut self, reply: ReplyId, feed: (String, String)) -> Result<(), EngineError> {
        self.event(WebEvent::UpdateFeed {
            reply,
            feed: feed.0,
            sig: feed.1,
        })
    }

    /// The answer the host was given for `reply`, if one was.
    fn replied(&self, reply: ReplyId) -> Option<&Result<Value, EngineError>> {
        self.host
            .replies
            .iter()
            .find(|(r, _)| *r == reply)
            .map(|(_, v)| v)
    }
}

fn word(u: &U) -> &'static str {
    u.state().word()
}

// ---- off means nothing -----------------------------------------------------------------------

/// The plan's `no_feed_means_no_requests`: a build with no feed or no key (R6) schedules no timer,
/// makes no request and starts nothing. Every command says why in the fixed sentence.
#[test]
fn no_feed_means_no_requests() -> Res<()> {
    let mut u = U::off()?;
    // Launch: `update.start` answers that nothing is scheduled, and the web engine heard nothing.
    let started = u.exec("update.start", Call::internal())?;
    assert!(
        matches!(&started, Outcome::Ready(v) if v["scheduled"] == json!(false)),
        "{started:?}"
    );
    assert!(u.web.applied.is_empty(), "{:?}", u.web.applied);
    // The commands that would check or install are refused, and ask nothing.
    for (id, call) in [
        ("update.checkNow", Call::ui()),
        ("update.install", Call::ui()),
        ("update.check", Call::internal()),
    ] {
        let err = u.exec(id, call).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unavailable, "{id}");
        assert_eq!(err.message, "Updates are not set up in this build.", "{id}");
    }
    assert!(u.web.applied.is_empty(), "{:?}", u.web.applied);
    assert!(u.host.replies.is_empty());
    assert_eq!(word(&u), "idle");
    assert!(!u.busy());
    // A timer that fires anyway (nothing armed it) starts nothing either.
    u.event(WebEvent::TimerFired { reply: ReplyId(1) })?;
    assert!(u.web.applied.is_empty());
    // A feed address with no key, or a key with no feed, is off too (`UpdateConfig::new`).
    assert!(UpdateConfig::new(FEED, "", false)?.is_none());
    assert!(UpdateConfig::new("", u.signer.public_key(), false)?.is_none());
    Ok(())
}

#[test]
fn the_updater_is_never_on_the_script_surface_of_a_real_world() -> Res<()> {
    let mut u = U::on(false, false)?;
    for id in [
        "update.start",
        "update.check",
        "update.checkNow",
        "update.install",
        "update.finish",
    ] {
        let err = u.exec(id, Call::script()).unwrap_err();
        assert_eq!(err.code, ErrorCode::SurfaceDenied, "{id}");
    }
    // The ForTest ones are on the script surface but refused outside a test world.
    for id in ["update.checkForTest", "update.installForTest"] {
        let err = u.exec(id, Call::script()).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unavailable, "{id}");
        assert_eq!(err.message, "only in a test world");
    }
    // The window cannot run the engine's own commands.
    for id in ["update.start", "update.check", "update.finish"] {
        let err = u.exec(id, Call::ui()).unwrap_err();
        assert_eq!(err.code, ErrorCode::SurfaceDenied, "{id}");
    }
    assert!(u.web.applied.is_empty());
    // On a real world they are not even listed (F7).
    let script: Vec<&str> = u
        .engine
        .list(Surface::Script)
        .into_iter()
        .filter(|id| id.starts_with("update."))
        .collect();
    assert!(script.is_empty(), "{script:?}");
    // In a test world with no feed injected they refuse with the same words as the window's.
    let mut t = U::off()?;
    t.engine = Engine::new(
        Registry::build(cmds::all())?,
        BrowserState {
            world_is_test: true,
            ..BrowserState::default()
        },
        Arc::new(FakeClock::new(1_000)),
    );
    // A test world lists them.
    let script: Vec<&str> = t
        .engine
        .list(Surface::Script)
        .into_iter()
        .filter(|id| id.starts_with("update."))
        .collect();
    assert_eq!(script, ["update.checkForTest", "update.installForTest"]);
    for id in ["update.checkForTest", "update.installForTest"] {
        let err = t.exec(id, Call::script()).unwrap_err();
        assert_eq!(err.message, "Updates are not set up in this build.", "{id}");
    }
    assert!(t.web.applied.is_empty());
    Ok(())
}

// ---- the schedule ----------------------------------------------------------------------------

#[test]
fn start_arms_one_first_check_a_minute_away_and_only_once() -> Res<()> {
    let mut u = U::on(false, false)?;
    let started = u.exec("update.start", Call::internal())?;
    assert!(
        matches!(&started, Outcome::Ready(v) if v["scheduled"] == json!(true)),
        "{started:?}"
    );
    let timers = u.timers();
    assert_eq!(timers.len(), 1, "{:?}", u.web.applied);
    assert_eq!(timers[0].0, cmds::FIRST_CHECK_MS);
    assert_eq!(cmds::FIRST_CHECK_MS, 60_000);
    assert!(
        u.fetches().is_empty(),
        "nothing is fetched until the timer fires"
    );
    assert!(u.engine.snapshot().update.scheduled);
    // A second start would arm a second chain: refused, and nothing more is armed.
    let err = u.exec("update.start", Call::internal()).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(u.timers().len(), 1);
    Ok(())
}

#[test]
fn the_tick_runs_a_silent_check_and_arms_the_next_one_for_a_day() -> Res<()> {
    let mut u = U::on(false, false)?;
    u.exec("update.start", Call::internal())?;
    let (_, tick) = u.timers()[0];
    let before = u.web.applied.len();
    u.event(WebEvent::TimerFired { reply: tick })?;
    // One feed request (the feed and its signature), the next tick (24 h, one-shot) and the
    // check's own timeout, all on fresh replies.
    let fetches = u.fetches();
    assert_eq!(fetches.len(), 1, "{:?}", u.effects(before));
    match u.effects(before).iter().find_map(|e| match e {
        Effect::UpdateFetchFeed { url, sig_url, .. } => Some((url.as_str(), sig_url.as_str())),
        _ => None,
    }) {
        Some((url, sig_url)) => {
            assert_eq!(url, FEED);
            assert_eq!(sig_url, "https://updates.emblem.test/appcast.json.minisig");
        }
        None => return Err("no feed fetch".into()),
    }
    let timers: Vec<u64> = u
        .effects(before)
        .iter()
        .filter_map(|e| match e {
            Effect::Timer { after_ms, .. } => Some(*after_ms),
            _ => None,
        })
        .collect();
    assert!(timers.contains(&cmds::CHECK_INTERVAL_MS), "{timers:?}");
    assert!(timers.contains(&cmds::CHECK_TIMEOUT_MS), "{timers:?}");
    assert_eq!(cmds::CHECK_INTERVAL_MS, 86_400_000);
    assert!(u.busy());
    // Silent: the Settings line does not flicker to "Checking".
    assert_eq!(word(&u), "idle");
    // The feed comes back with a newer build: an offer, and nobody was told (no reply).
    let feed = u.feed(1_001, |_| {})?;
    u.answer_feed(fetches[0], feed)?;
    assert_eq!(word(&u), "offer");
    assert!(!u.busy());
    assert!(u.host.replies.is_empty(), "{:?}", u.host.replies);
    // With auto_update off an offer is only offered: no download.
    assert!(u.stages().is_empty());
    // A day later the next tick checks again.
    let next = u
        .timers()
        .into_iter()
        .find(|(ms, _)| *ms == cmds::CHECK_INTERVAL_MS)
        .map(|(_, r)| r)
        .ok_or("no daily timer")?;
    u.event(WebEvent::TimerFired { reply: next })?;
    assert_eq!(u.fetches().len(), 2);
    Ok(())
}

#[test]
fn a_tick_while_a_check_is_out_skips_the_day_but_keeps_the_schedule() -> Res<()> {
    let mut u = U::on(false, false)?;
    u.exec("update.start", Call::internal())?;
    let reply = u.pending("update.checkNow", Call::ui())?;
    assert!(u.busy());
    let (_, tick) = u.timers()[0];
    u.event(WebEvent::TimerFired { reply: tick })?;
    // No second fetch; another daily timer is armed all the same.
    assert_eq!(u.fetches(), [reply]);
    assert_eq!(
        u.timers()
            .iter()
            .filter(|(ms, _)| *ms == cmds::CHECK_INTERVAL_MS)
            .count(),
        1
    );
    Ok(())
}

// ---- check now -------------------------------------------------------------------------------

#[test]
fn check_now_is_pending_asks_for_the_feed_and_answers_the_offer() -> Res<()> {
    let mut u = U::on(false, false)?;
    let before = u.web.applied.len();
    let reply = u.pending("update.checkNow", Call::ui())?;
    assert_eq!(word(&u), "checking");
    assert!(u.busy());
    // The feed request and a timeout on the same reply; no daily timer (Check now is not the
    // schedule).
    assert_eq!(u.fetches(), [reply]);
    assert!(
        u.effects(before).iter().any(|e| matches!(e,
            Effect::Timer { after_ms, reply: r } if *r == reply && *after_ms == cmds::CHECK_TIMEOUT_MS)),
        "{:?}",
        u.effects(before)
    );
    assert!(
        u.timers()
            .iter()
            .all(|(ms, _)| *ms != cmds::CHECK_INTERVAL_MS)
    );
    let feed = u.feed(1_001, |_| {})?;
    u.answer_feed(reply, feed)?;
    assert_eq!(word(&u), "offer");
    assert!(!u.busy());
    match u.replied(reply) {
        Some(Ok(v)) => {
            assert_eq!(v["state"], json!("offer"));
            assert_eq!(v["version"], json!("0.1.1"));
            assert_eq!(v["build"], json!(1001));
        }
        other => return Err(format!("{other:?}").into()),
    }
    let UpdateState::Offer(offer) = u.state() else {
        return Err("not an offer".into());
    };
    assert_eq!(offer.notes, "Fixes things.");
    assert_eq!(offer.url.as_str(), ARCHIVE);
    // The answer of one reply is given once.
    assert_eq!(u.host.replies.len(), 1);
    Ok(())
}

#[test]
fn up_to_date_and_needs_a_newer_macos_are_states_not_errors() -> Res<()> {
    let mut u = U::on(false, false)?;
    let r = u.pending("update.checkNow", Call::ui())?;
    let feed = u.feed(1_000, |_| {})?;
    u.answer_feed(r, feed)?;
    assert_eq!(word(&u), "upToDate");
    assert!(matches!(u.replied(r), Some(Ok(v)) if v["state"] == json!("upToDate")));
    let r = u.pending("update.checkNow", Call::ui())?;
    let feed = u.feed(1_005, |f| f["min_os"] = json!("99"))?;
    u.answer_feed(r, feed)?;
    assert_eq!(
        u.state(),
        &UpdateState::NeedsNewerMacOs {
            min_os: "99".to_owned()
        }
    );
    assert!(matches!(u.replied(r), Some(Ok(v)) if v["state"] == json!("needsNewerMacOs")));
    Ok(())
}

/// The plan's `bad_update_rejected` at the engine's level (Review Focus 5): every way a feed can be
/// wrong ends as `failed` with its own fixed reason, the reply is an error with that sentence, and no
/// download is ever started. (The domain's own table has the full list of bad feeds.)
#[test]
fn bad_update_rejected() -> Res<()> {
    type Tweak = Box<dyn Fn(&mut Value)>;
    let rows: Vec<(&str, Tweak, bool, UpdateFailure)> = vec![
        (
            "a bad signature",
            Box::new(|_| {}),
            true,
            UpdateFailure::BadSignature,
        ),
        (
            "another host",
            Box::new(|f| f["url"] = json!("https://evil.test/Emblem.zip")),
            false,
            UpdateFailure::WrongHost,
        ),
        (
            "plain http",
            Box::new(|f| f["url"] = json!("http://updates.emblem.test/Emblem.zip")),
            false,
            UpdateFailure::WrongHost,
        ),
        (
            "an older version",
            Box::new(|f| f["build"] = json!(999)),
            false,
            UpdateFailure::Older,
        ),
        (
            "a build that is not a number",
            Box::new(|f| f["build"] = json!("1001")),
            false,
            UpdateFailure::Malformed,
        ),
        (
            "a missing field",
            Box::new(|f| {
                if let Some(o) = f.as_object_mut() {
                    o.remove("sha256");
                }
            }),
            false,
            UpdateFailure::Malformed,
        ),
    ];
    for (name, tweak, tamper, want) in rows {
        let mut u = U::on(true, false)?; // auto_update on: even then a bad feed starts no download
        let reply = u.pending("update.checkNow", Call::ui())?;
        let (mut text, sig) = u.feed(1_001, |f| tweak(f))?;
        if tamper {
            // Signed, then one byte changed.
            text = text.replace("1001", "1002");
        }
        u.answer_feed(reply, (text, sig))?;
        assert_eq!(
            u.state(),
            &UpdateState::Failed {
                step: UpdateStep::Check,
                why: want
            },
            "{name}"
        );
        assert!(!u.busy(), "{name}");
        match u.replied(reply) {
            Some(Err(e)) => {
                assert_eq!(e.message, want.sentence(), "{name}");
                assert_eq!(e.code, want.code(), "{name}");
            }
            other => return Err(format!("{name}: {other:?}").into()),
        }
        assert!(u.stages().is_empty(), "{name}: a download was started");
    }
    // Another key signed it.
    let mut u = U::on(true, false)?;
    let reply = u.pending("update.checkNow", Call::ui())?;
    let other = TestSigner::generate()?;
    let text = u.feed(1_001, |_| {})?.0;
    let sig = other.sign(text.as_bytes())?;
    u.answer_feed(reply, (text, sig))?;
    assert_eq!(
        u.state(),
        &UpdateState::Failed {
            step: UpdateStep::Check,
            why: UpdateFailure::BadSignature
        }
    );
    assert!(u.stages().is_empty());
    // A feed over its bound is refused before it is parsed, whatever it says.
    let mut u = U::on(true, false)?;
    let reply = u.pending("update.checkNow", Call::ui())?;
    let huge = "x".repeat(70 * 1024);
    let sig = u.signer.sign(huge.as_bytes())?;
    u.answer_feed(reply, (huge, sig))?;
    assert_eq!(
        u.state(),
        &UpdateState::Failed {
            step: UpdateStep::Check,
            why: UpdateFailure::Malformed
        }
    );
    Ok(())
}

#[test]
fn the_app_failing_to_fetch_is_a_failed_check_with_the_apps_reason() -> Res<()> {
    let mut u = U::on(false, false)?;
    let r = u.pending("update.checkNow", Call::ui())?;
    u.event(WebEvent::UpdateFailed {
        reply: r,
        why: UpdateFailure::Offline,
    })?;
    assert_eq!(
        u.state(),
        &UpdateState::Failed {
            step: UpdateStep::Check,
            why: UpdateFailure::Offline
        }
    );
    assert!(
        matches!(u.replied(r), Some(Err(e)) if e.message == "Couldn't reach the update server.")
    );
    // Another check is allowed after a failure.
    assert!(u.pending("update.checkNow", Call::ui()).is_ok());
    Ok(())
}

// ---- stale answers and late timers -----------------------------------------------------------

/// A timer of an earlier check must not end a newer one, and an answer for a request that was
/// replaced is dropped (Tasks 13 and 14's lesson, with the reply id as the guard).
#[test]
fn a_timer_of_an_earlier_check_does_not_end_a_newer_one() -> Res<()> {
    let mut u = U::on(false, false)?;
    // Check A times out.
    let a = u.pending("update.checkNow", Call::ui())?;
    u.event(WebEvent::TimerFired { reply: a })?;
    assert_eq!(
        u.state(),
        &UpdateState::Failed {
            step: UpdateStep::Check,
            why: UpdateFailure::Timeout
        }
    );
    assert!(matches!(u.replied(a), Some(Err(e)) if e.code == ErrorCode::Timeout));
    // Check B starts.
    let b = u.pending("update.checkNow", Call::ui())?;
    assert_ne!(a, b);
    assert_eq!(word(&u), "checking");
    let replies = u.host.replies.len();
    // A's network answer comes late: dropped. A's timer fires again: nothing.
    let late = u.feed(1_001, |_| {})?;
    u.answer_feed(a, late)?;
    u.event(WebEvent::TimerFired { reply: a })?;
    u.event(WebEvent::UpdateFailed {
        reply: a,
        why: UpdateFailure::Offline,
    })?;
    assert_eq!(word(&u), "checking", "an earlier request ended a newer one");
    assert!(u.busy());
    assert_eq!(
        u.host.replies.len(),
        replies,
        "a late answer reached the host"
    );
    // B finishes normally, once; its own timer firing afterwards changes nothing.
    let feed = u.feed(1_002, |_| {})?;
    u.answer_feed(b, feed)?;
    assert_eq!(word(&u), "offer");
    u.event(WebEvent::TimerFired { reply: b })?;
    assert_eq!(word(&u), "offer");
    assert_eq!(u.host.replies.len(), replies + 1);
    // And B's answer arriving twice answers once.
    let again = u.feed(1_003, |_| {})?;
    u.answer_feed(b, again)?;
    assert_eq!(u.host.replies.len(), replies + 1);
    assert!(matches!(u.state(), UpdateState::Offer(o) if o.build == 1_002));
    Ok(())
}

#[test]
fn an_answer_nobody_waits_for_is_refused_by_the_command_too() -> Res<()> {
    // The engine drops an answer whose wait is gone before it reaches `update.finish`; the command
    // refuses what is left if called directly: nothing is out, or the state is not the one it answers.
    let mut u = U::on(false, false)?;
    let stale = json!({"reply": 99, "silent": false, "outcome": {"kind": "staged", "build": 1001}});
    let err = u
        .engine
        .execute(
            "update.finish",
            stale,
            Call::internal(),
            &mut u.web,
            &mut u.host,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    // Nothing is out, so a feed or a failure has nothing to end either: refused, state unchanged.
    let (feed, sig) = u.feed(1_001, |_| {})?;
    for stale in [
        json!({"reply": 99, "silent": false, "outcome": {"kind": "feed", "feed": feed, "sig": sig}}),
        json!({"reply": 99, "silent": false, "outcome": {"kind": "failed", "step": "Check", "why": "Offline"}}),
        json!({"reply": 99, "silent": true, "outcome": {"kind": "failed", "step": "Download", "why": "Offline"}}),
    ] {
        let err = u
            .engine
            .execute(
                "update.finish",
                stale,
                Call::internal(),
                &mut u.web,
                &mut u.host,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        assert_eq!(word(&u), "idle");
    }
    // A check is out: a staged answer is not its answer.
    u.pending("update.checkNow", Call::ui())?;
    let stale = json!({"reply": 99, "silent": false, "outcome": {"kind": "staged", "build": 1001}});
    let err = u
        .engine
        .execute(
            "update.finish",
            stale,
            Call::internal(),
            &mut u.web,
            &mut u.host,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(word(&u), "checking");
    Ok(())
}

#[test]
fn a_second_check_or_install_while_one_is_out_is_refused() -> Res<()> {
    let mut u = U::on(false, false)?;
    let r = u.pending("update.checkNow", Call::ui())?;
    let err = u.exec("update.checkNow", Call::ui()).unwrap_err();
    assert_eq!(err.message, "An update is already being fetched.");
    let err = u.exec("update.install", Call::ui()).unwrap_err();
    assert_eq!(err.message, "An update is already being fetched.");
    assert_eq!(u.fetches(), [r], "no second request");
    Ok(())
}

// ---- install ---------------------------------------------------------------------------------

/// A state with an offer (build 1001) to install.
fn offered(auto_update: bool) -> Res<U> {
    let mut u = U::on(auto_update, false)?;
    let r = u.pending("update.checkNow", Call::ui())?;
    let feed = u.feed(1_001, |_| {})?;
    u.answer_feed(r, feed)?;
    Ok(u)
}

#[test]
fn install_needs_an_offer() -> Res<()> {
    let mut u = U::on(false, false)?;
    let err = u.exec("update.install", Call::ui()).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(err.message, "There is no update to install.");
    assert!(u.stages().is_empty());
    // Up to date is no offer either.
    let r = u.pending("update.checkNow", Call::ui())?;
    let feed = u.feed(1_000, |_| {})?;
    u.answer_feed(r, feed)?;
    assert!(u.exec("update.install", Call::ui()).is_err());
    Ok(())
}

#[test]
fn install_downloads_and_stages_and_a_second_click_is_refused() -> Res<()> {
    let mut u = offered(false)?;
    let before = u.web.applied.len();
    let reply = u.pending("update.install", Call::ui())?;
    assert_eq!(
        u.state(),
        &UpdateState::Downloading {
            version: "0.1.1".to_owned(),
            build: 1_001
        }
    );
    assert_eq!(u.stages(), [(reply, 1_001, false)]);
    assert!(
        u.effects(before).iter().any(|e| matches!(e,
            Effect::Timer { after_ms, reply: r } if *r == reply && *after_ms == cmds::INSTALL_TIMEOUT_MS)),
        "{:?}",
        u.effects(before)
    );
    assert_eq!(cmds::INSTALL_TIMEOUT_MS, 1_200_000);
    // A second click while it runs: refused, and nothing more is asked of the app.
    let err = u.exec("update.install", Call::ui()).unwrap_err();
    assert_eq!(err.message, "An update is already being fetched.");
    let err = u.exec("update.checkNow", Call::ui()).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert_eq!(u.stages().len(), 1);
    // Staged.
    u.event(WebEvent::UpdateStaged {
        reply,
        build: 1_001,
    })?;
    assert_eq!(
        u.state(),
        &UpdateState::Staged {
            version: "0.1.1".to_owned(),
            build: 1_001
        }
    );
    assert!(!u.busy());
    assert!(matches!(u.replied(reply), Some(Ok(v)) if v["state"] == json!("staged")));
    // Nothing restarts: no effect that opens, quits or reloads anything was asked for.
    assert!(
        u.web.applied.iter().all(|e| matches!(
            e,
            Effect::UpdateFetchFeed { .. } | Effect::UpdateStage { .. } | Effect::Timer { .. }
        )),
        "{:?}",
        u.web.applied
    );
    // Staged is not installable again.
    assert!(u.exec("update.install", Call::ui()).is_err());
    // A later check that finds the same build leaves it staged; a newer one is offered.
    let r = u.pending("update.checkNow", Call::ui())?;
    assert_eq!(word(&u), "staged", "a check does not hide a staged update");
    let feed = u.feed(1_001, |_| {})?;
    u.answer_feed(r, feed)?;
    assert_eq!(word(&u), "staged");
    let r = u.pending("update.checkNow", Call::ui())?;
    let feed = u.feed(1_002, |f| f["version"] = json!("0.1.2"))?;
    u.answer_feed(r, feed)?;
    assert!(matches!(u.state(), UpdateState::Offer(o) if o.build == 1_002));
    // A failed check while staged leaves it staged.
    let mut u = offered(false)?;
    let r = u.pending("update.install", Call::ui())?;
    u.event(WebEvent::UpdateStaged {
        reply: r,
        build: 1_001,
    })?;
    let r = u.pending("update.checkNow", Call::ui())?;
    u.event(WebEvent::UpdateFailed {
        reply: r,
        why: UpdateFailure::Offline,
    })?;
    assert_eq!(word(&u), "staged");
    Ok(())
}

#[test]
fn a_failed_install_says_why_and_can_be_tried_again() -> Res<()> {
    for (why, name) in [
        (UpdateFailure::BadHash, "the archive does not match"),
        (UpdateFailure::BadSignature, "its signature is not ours"),
        (UpdateFailure::TooLarge, "too large"),
        (UpdateFailure::Archive, "not a safe package"),
        (UpdateFailure::Mismatch, "not the feed's entry"),
        (UpdateFailure::Disk, "cannot be kept"),
    ] {
        let mut u = offered(false)?;
        let r = u.pending("update.install", Call::ui())?;
        u.event(WebEvent::UpdateFailed { reply: r, why })?;
        assert_eq!(
            u.state(),
            &UpdateState::Failed {
                step: UpdateStep::Download,
                why
            },
            "{name}"
        );
        assert!(!u.busy(), "{name}");
        assert!(
            matches!(u.replied(r), Some(Err(e)) if e.message == why.sentence()),
            "{name}"
        );
        // Not stuck: the person checks again (the offer is gone with the failure).
        assert!(u.pending("update.checkNow", Call::ui()).is_ok(), "{name}");
    }
    // The download times out.
    let mut u = offered(false)?;
    let r = u.pending("update.install", Call::ui())?;
    u.event(WebEvent::TimerFired { reply: r })?;
    assert_eq!(
        u.state(),
        &UpdateState::Failed {
            step: UpdateStep::Download,
            why: UpdateFailure::Timeout
        }
    );
    // Its late answer is dropped.
    u.event(WebEvent::UpdateStaged {
        reply: r,
        build: 1_001,
    })?;
    assert_eq!(word(&u), "failed");
    Ok(())
}

#[test]
fn an_answer_for_another_build_does_not_stage_this_one() -> Res<()> {
    let mut u = offered(false)?;
    let r = u.pending("update.install", Call::ui())?;
    u.event(WebEvent::UpdateStaged {
        reply: r,
        build: 1_002,
    })?;
    // Not staged, not stuck: the step failed as a mismatch and the person is told.
    assert_eq!(
        u.state(),
        &UpdateState::Failed {
            step: UpdateStep::Download,
            why: UpdateFailure::Mismatch
        }
    );
    assert!(!u.busy());
    assert!(
        matches!(u.replied(r), Some(Err(e)) if e.message == UpdateFailure::Mismatch.sentence())
    );
    Ok(())
}

/// The app never answers (its thread died): the timer ends the wait, so the state is never stuck.
#[test]
fn an_effect_the_app_refuses_ends_the_step_instead_of_leaving_it_stuck() -> Res<()> {
    let mut u = U::on(false, false)?;
    u.web.refuse = Some(|e| matches!(e, Effect::UpdateFetchFeed { .. }));
    let r = u.pending("update.checkNow", Call::ui())?;
    assert_eq!(
        u.state(),
        &UpdateState::Failed {
            step: UpdateStep::Check,
            why: UpdateFailure::Off
        }
    );
    assert!(!u.busy());
    assert!(matches!(u.replied(r), Some(Err(_))));
    Ok(())
}

// ---- auto_update -----------------------------------------------------------------------------

#[test]
fn auto_update_stages_an_offer_without_a_click_and_silently() -> Res<()> {
    let mut u = U::on(true, false)?;
    u.exec("update.start", Call::internal())?;
    let (_, tick) = u.timers()[0];
    u.event(WebEvent::TimerFired { reply: tick })?;
    let fetch = u.fetches()[0];
    let feed = u.feed(1_001, |_| {})?;
    u.answer_feed(fetch, feed)?;
    // The daily check found an offer and staged it at once: asked of the app as an automatic stage.
    let stages = u.stages();
    assert_eq!(stages.len(), 1);
    assert_eq!((stages[0].1, stages[0].2), (1_001, true));
    assert_eq!(word(&u), "downloading");
    assert!(u.busy());
    u.event(WebEvent::UpdateStaged {
        reply: stages[0].0,
        build: 1_001,
    })?;
    assert_eq!(word(&u), "staged");
    // Nobody was told, at any point.
    assert!(u.host.replies.is_empty(), "{:?}", u.host.replies);
    // A failure of the automatic download is silent too, and shown as the state.
    let mut u = U::on(true, false)?;
    u.exec("update.start", Call::internal())?;
    let (_, tick) = u.timers()[0];
    u.event(WebEvent::TimerFired { reply: tick })?;
    let feed = u.feed(1_001, |_| {})?;
    u.answer_feed(u.fetches()[0], feed)?;
    let stage = u.stages()[0].0;
    u.event(WebEvent::UpdateFailed {
        reply: stage,
        why: UpdateFailure::BadHash,
    })?;
    assert_eq!(
        u.state(),
        &UpdateState::Failed {
            step: UpdateStep::Download,
            why: UpdateFailure::BadHash
        }
    );
    assert!(u.host.replies.is_empty());
    // Check now with the switch on answers the check (an automatic download then starts).
    let mut u = U::on(true, false)?;
    let r = u.pending("update.checkNow", Call::ui())?;
    let feed = u.feed(1_001, |_| {})?;
    u.answer_feed(r, feed)?;
    assert!(matches!(u.replied(r), Some(Ok(v)) if v["state"] == json!("downloading")));
    assert_eq!(u.stages().len(), 1);
    Ok(())
}

#[test]
fn auto_update_off_never_downloads_by_itself() -> Res<()> {
    let mut u = U::on(false, false)?;
    u.exec("update.start", Call::internal())?;
    let (_, tick) = u.timers()[0];
    u.event(WebEvent::TimerFired { reply: tick })?;
    let feed = u.feed(1_001, |_| {})?;
    u.answer_feed(u.fetches()[0], feed)?;
    assert_eq!(word(&u), "offer");
    assert!(u.stages().is_empty());
    // And a failed silent check leaves what the person saw as it was.
    let mut u = offered(false)?;
    u.exec("update.check", Call::internal())?;
    let fetch = *u.fetches().last().ok_or("no fetch")?;
    u.event(WebEvent::UpdateFailed {
        reply: fetch,
        why: UpdateFailure::Offline,
    })?;
    assert_eq!(
        word(&u),
        "offer",
        "a failed background check changed the line"
    );
    Ok(())
}

// ---- a copy that cannot update itself ----------------------------------------------------------

/// The reviewer's I2: the folder the app is in is not writable, so an update could never be swapped
/// in. A check may still show that a newer version exists, but Install is refused with the plain
/// sentence, nothing is ever downloaded, and `auto_update` downloads nothing either (it used to fetch
/// 15 MB at every launch, for ever, and Settings promised the install).
#[test]
fn a_copy_that_cannot_update_itself_sees_the_offer_but_downloads_nothing() -> Res<()> {
    let sentence = emblem_domain::update::NOT_WRITABLE_SENTENCE;
    assert_eq!(sentence, UpdateFailure::NotWritable.sentence());
    for auto_update in [false, true] {
        let mut u = U::unwritable(auto_update)?;
        let r = u.pending("update.checkNow", Call::ui())?;
        let feed = u.feed(1_001, |_| {})?;
        u.answer_feed(r, feed)?;
        // The offer is there to see (the person learns a newer version exists) ...
        assert_eq!(word(&u), "offer", "auto_update {auto_update}");
        assert!(
            matches!(u.replied(r), Some(Ok(v)) if v["state"] == json!("offer") && v["canInstall"] == json!(false))
        );
        // ... but nothing is downloaded, even with the switch on.
        assert!(
            u.stages().is_empty(),
            "auto_update {auto_update}: a download started"
        );
        // Install is refused, with the plain sentence, and asks nothing of the app.
        let err = u.exec("update.install", Call::ui()).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unavailable);
        assert_eq!(err.message, sentence);
        assert!(u.stages().is_empty());
        assert_eq!(word(&u), "offer");
        assert!(!u.busy());
    }
    // The same copy where the folder can be written: Install works (the control).
    let mut u = U::on(false, false)?;
    let r = u.pending("update.checkNow", Call::ui())?;
    let feed = u.feed(1_001, |_| {})?;
    u.answer_feed(r, feed)?;
    assert!(matches!(u.replied(r), Some(Ok(v)) if v["canInstall"] == json!(true)));
    assert!(u.pending("update.install", Call::ui()).is_ok());
    Ok(())
}

// ---- the bench's presses ---------------------------------------------------------------------

#[test]
fn the_for_test_presses_are_the_same_code_in_a_test_world() -> Res<()> {
    let mut u = U::on(false, true)?;
    let r = u.pending("update.checkForTest", Call::script())?;
    assert_eq!(word(&u), "checking");
    assert_eq!(u.fetches(), [r]);
    let feed = u.feed(1_001, |_| {})?;
    u.answer_feed(r, feed)?;
    assert!(matches!(u.replied(r), Some(Ok(v)) if v["state"] == json!("offer")));
    let r = u.pending("update.installForTest", Call::script())?;
    assert_eq!(u.stages().len(), 1);
    u.event(WebEvent::UpdateStaged {
        reply: r,
        build: 1_001,
    })?;
    assert!(matches!(u.replied(r), Some(Ok(v)) if v["state"] == json!("staged")));
    Ok(())
}
