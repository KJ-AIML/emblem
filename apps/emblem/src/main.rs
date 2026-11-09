//! `emblem`: the GPUI app. Views only: every action is `Engine::execute`. `gpui` is allowed in
//! this crate and in `emblem-sys-mac` only (ADR-001 "Crate tree"); `unsafe` is forbidden here,
//! so every FFI call goes through `emblem-sys-mac` or `emblem-web-wk`.
//!
//! Launch, in this order:
//! 1. the panic sinks of both FFI trampolines (R5) log to stderr;
//! 2. the command line (`--world NAME`; a debug build without it is world `dev`, R9);
//! 3. the profile folder of the world, created if missing;
//! 4. `Store::open`, then our pid in `<profile>/emblem.pid` (removed on a clean quit). Another
//!    Emblem on this world holds the store's lock (`StoreError::Locked`): bring the process its
//!    pid file names to the front (`activate_pid`) and exit 0. Any other failure exits 1;
//! 5. settings, session, history, site icons, downloads, bookmarks and hidden items; a part that cannot be read is logged
//!    and starts
//!    at its defaults. A session or settings the store failed to read (an error, not a record it set
//!    aside) is read-only for the run: `AppHost` drops its records, so the stored one survives;
//! 6. the `BrowserState`, with `world_is_test`, `kill_for_test`, `sheets_missing` and `pip_missing` from the web engine, and in a
//!    test world the extra Shield domains of `EMBLEM_TEST_SHIELD_EXTRA` (`cargo xtask bench`); the
//!    network bridge (`net`, R2), whose answers join WebKit's events in one queue;
//! 7. the `Engine`, over `cmds::all()` and the system clock;
//! 8. `shield.install` and `curtain.sync` (what the person hid, told to the web engine before any
//!    page loads), then 9. `session.restore` (one blank tab when there is no session);
//! 10. the menus and keys; 11. the memory-pressure source; 12. `tabs.tick` every 30 s;
//! 13. the script socket, in a test world or when `settings.script_socket` is on (R9, `script`);
//!
//! and then the window (`ui::window`).

mod app;
mod net;
mod script;
mod timers;
mod ui;
mod wiring;
mod world_args;

use std::process::ExitCode;
use std::sync::Arc;

use emblem_domain::BrowserState;
use emblem_engine::{Engine, Registry, WebEngine as _, WebEvent, cmds};
use emblem_primitives::World;
use emblem_sys_mac::{safari, trampoline};
use emblem_web_wk::{EventSink, WkEngine};
use gpui::{App, AppContext as _};
use serde_json::json;

use crate::app::Browser;
use crate::wiring::{AppHost, AppWeb, OpenError, Profile, SystemClock, log};

fn main() -> ExitCode {
    // 1. Both sinks: the first call wins, and nothing else sets them.
    trampoline::set_sink(wiring::log_panic);
    emblem_web_wk::wk::set_sink(wiring::log_panic);

    // 2.
    let args = match world_args::parse(
        std::env::args().skip(1),
        cfg!(debug_assertions),
        std::env::current_exe().ok().as_deref(),
    ) {
        Ok(args) => args,
        Err(e) => {
            log(&e.to_string());
            return ExitCode::from(2);
        }
    };
    let world = args.world;

    // 3 to 5.
    let profile =
        match wiring::home().and_then(|home| wiring::open_profile(&home, &world, &SystemClock)) {
            Ok(profile) => profile,
            Err(OpenError::Locked(dir)) => {
                // The Emblem that holds this world wrote its pid next to the store.
                let shown = wiring::read_pid_file(&dir).is_some_and(emblem_sys_mac::activate_pid);
                log(&format!(
                    "Emblem is already running for world {}{}",
                    world_name(&world),
                    if shown {
                        "; brought it to the front"
                    } else {
                        ""
                    }
                ));
                return ExitCode::SUCCESS;
            }
            Err(OpenError::Failed(why)) => {
                log(&format!("cannot open the profile: {why}"));
                return ExitCode::FAILURE;
            }
        };

    gpui_platform::application().run(move |cx: &mut App| {
        trampoline::guard(|| {
            if let Err(why) = start(&world, profile, cx) {
                log(&format!("cannot start: {why}"));
                std::process::exit(1);
            }
        });
    });
    ExitCode::SUCCESS
}

/// The extra Shield rules of a test world (`EMBLEM_TEST_SHIELD_EXTRA`); none in the real world,
/// whatever the environment says (R9).
fn test_shield_extra(world: &World) -> Vec<emblem_domain::shield::Rule> {
    if !world.is_test() {
        return Vec::new();
    }
    std::env::var(wiring::TEST_SHIELD_EXTRA)
        .map(|v| wiring::test_shield_extra(&v))
        .unwrap_or_default()
}

fn world_name(world: &World) -> &str {
    match world {
        World::Real => "Emblem",
        World::Named(name) => name.as_str(),
    }
}

/// Steps 6 to 12, and the window.
fn start(world: &World, profile: Profile, cx: &mut App) -> Result<(), String> {
    let Profile {
        dir,
        pid_file,
        store,
        settings,
        session,
        history,
        icons,
        downloads,
        bookmarks,
        bookmarks_outcome,
        curtain,
        read_only,
    } = profile;

    // Read before the settings move into the state.
    let startup_notice = ui::notice::startup_with_curtain(&read_only, bookmarks_outcome, &curtain);
    let announced = ui::notice::announced(&read_only);
    let script_on = script::allowed(world, settings.script_socket);
    let profile_dir = dir.clone();

    // WebKit's events are queued here and handed to the engine by the browser's task. The network
    // bridge's answers (from its own threads) join the same queue.
    let (events_in, events_out) = futures::channel::mpsc::unbounded::<WebEvent>();
    let net_events = events_in.clone();
    // Emblem's own requests carry the pages' user agent: nothing to tell them apart by.
    let safari_version = safari::version();
    let user_agent = emblem_domain::user_agent::full(safari_version.as_deref());
    let net = net::NetBridge::spawn(user_agent, move |e| {
        // Err only once the browser (the receiver) is gone, at shutdown.
        let _gone = net_events.unbounded_send(e);
    });
    let sink: EventSink = Box::new(move |e| {
        // Err only once the browser (the receiver) is gone, at shutdown.
        let _gone = events_in.unbounded_send(e);
    });
    let downloads = emblem_domain::Downloads::restored(downloads);
    let home = wiring::home().map_err(|_| "HOME is not set".to_owned())?;
    let download_setup = emblem_web_wk::DownloadSetup {
        dir: wiring::downloads_dir(&home, world, &dir),
        first_id: downloads.next_id(),
    };
    let wk = WkEngine::new(world, dir, safari_version, sink, download_setup)
        .map_err(|e| e.to_string())?;
    let caps = wk.capabilities();

    // 6, 7.
    let state = BrowserState {
        settings,
        history,
        // What the store gave back is on disk already.
        icons_persisted: icons.keys().cloned().collect(),
        icons,
        downloads,
        bookmarks,
        curtain: curtain.curtain,
        world_is_test: world.is_test(),
        kill_for_test: caps.kill_for_test,
        sheets_missing: !caps.host_style_sheets,
        pip_missing: !caps.pip,
        shield_test_extra: test_shield_extra(world),
        ..BrowserState::default()
    };
    let registry = Registry::build(cmds::all()).map_err(|e| e.to_string())?;
    let engine = Engine::new(registry, state, Arc::new(SystemClock))
        .with_stopwatch(Arc::new(wiring::InstantStopwatch));
    let mut host = AppHost::new(wiring::spawn_writer(store), pid_file, read_only);
    // The launch notice says these kinds are not saved: a dropped record of one is no news.
    host.announce(&announced);
    let browser = cx.new(|cx| Browser::new(engine, AppWeb::new(wk), host, net, events_out, cx));

    // What could not be read (or was mended) is said once, in the notice bar.
    if let Some(notice) = startup_notice {
        app::with_browser(&browser, cx, |b, cx| b.show_notice(notice, cx));
    }

    // 8, 9. The hidden items go to the web engine before the first page loads (`curtain.sync`), so
    // a restored page is hidden at its first paint.
    app::with_browser(&browser, cx, |b, cx| {
        b.internal("shield.install", json!({}), cx);
        b.internal("curtain.sync", json!({}), cx);
        let restored = b.internal(
            "session.restore",
            wiring::restore_params(session.as_ref()),
            cx,
        );
        if cfg!(debug_assertions) {
            let tabs = &b.state().strip.tabs;
            let with_view = tabs.iter().filter(|t| t.life.has_view()).count();
            log(&format!(
                "world {}: session.restore {}; {} tabs, {with_view} with a web view",
                world_name(world),
                restored.unwrap_or_default(),
                tabs.len(),
            ));
        }
    });

    // 10 to 12.
    app::install_keys_and_menus(&browser, cx);
    app::with_browser(&browser, cx, |b, cx| {
        b.watch_memory_pressure(cx);
        timers::start_tick(cx);
    });

    // 13.
    if script_on {
        let (requests_in, requests) = futures::channel::mpsc::unbounded::<script::Request>();
        let forward: script::Forward = Arc::new(move |r| requests_in.unbounded_send(r).is_ok());
        match script::open(
            world,
            script_on,
            &profile_dir,
            &std::env::temp_dir(),
            forward,
        ) {
            Ok(Some(server)) => {
                log(&format!("script socket: {}", server.path().display()));
                app::with_browser(&browser, cx, |b, cx| {
                    b.serve_script(server, requests, cx);
                });
            }
            Ok(None) => {}
            Err(e) => log(&format!("script socket: {e}")),
        }
    }

    ui::window::open(browser, cx)?;
    cx.activate(true);
    Ok(())
}
