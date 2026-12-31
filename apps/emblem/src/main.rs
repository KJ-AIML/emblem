//! `emblem`: the GPUI app. Views only: every action is `Engine::execute`. `gpui` is allowed in
//! this crate and in `emblem-sys-mac` only (ADR-001 "Crate tree"); `unsafe` is forbidden here,
//! so every FFI call goes through `emblem-sys-mac` or `emblem-web-wk`.
//!
//! Launch, in this order:
//! 1. the panic sinks of both FFI trampolines (R5) log to stderr;
//! 2. the command line (`--world NAME`; a debug build without it is world `dev`, R9; a test world in a
//!    debug build may also carry `--update-feed`, `--update-key` and `--update-build`, for the
//!    updater's tests: the real world has no override of any kind). Then, before anything else, a
//!    staged update, if there is one, is swapped in and the new app opened (`updater::apply_at_launch`:
//!    the real world and an installed bundle only, with the blueprint's feed and key filled in:
//!    never in a test world or an unbundled binary; it never restarts a running session). The swap
//!    takes the profile's store lock first, so it never runs under another Emblem (then nothing is
//!    done about updates and step 4 brings that one to the front), and releases it before the new
//!    app is opened;
//! 3. the profile folder of the world, created if missing;
//! 4. `Store::open`, then our pid in `<profile>/emblem.pid` (removed on a clean quit). Another
//!    Emblem on this world holds the store's lock (`StoreError::Locked`): bring the process its
//!    pid file names to the front (`activate_pid`) and exit 0. Any other failure exits 1;
//! 5. the settings and the list of profiles (the world's file), then, when the `spaces` flag is on and
//!    the current profile is not Personal, that profile's own file (`<world>/Profiles/<id>/emblem.redb`,
//!    opened now and no other: the rest are opened when the person enters them; a profile that cannot be
//!    opened leaves the run in Personal and says so); then the open profile's session, history, site icons,
//!    downloads, bookmarks, hidden items and spaces; a part that cannot be read is logged
//!    and starts
//!    at its defaults. A session or settings the store failed to read (an error, not a record it set
//!    aside) is read-only for the run: `AppHost` drops its records, so the stored one survives;
//! 6. the `BrowserState`, with `world_is_test`, `kill_for_test`, `sheets_missing` and `pip_missing` from the web engine, and in a
//!    test world the extra Shield domains of `EMBLEM_TEST_SHIELD_EXTRA` (`cargo xtask bench`); the
//!    network bridge (`net`, R2), whose answers join WebKit's events in one queue;
//! 7. the `Engine`, over `cmds::all()` and the system clock;
//! 8. `shield.install`, `curtain.sync` (what the person hid, told to the web engine before any
//!    page loads) and `update.start` (the daily update check's first one-shot timer, only with a feed
//!    and a key: nothing at all otherwise), then 9. `session.restore` (one blank tab when there is no
//!    session);
//! 10. the menus and keys; 11. the memory-pressure source; 12. `tabs.tick` every 30 s;
//! 13. the script socket, in a test world or when `settings.script_socket` is on (R9, `script`);
//!
//! and then the window (`ui::window`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(any(target_os = "macos", windows))]
mod activity;
#[cfg(any(target_os = "macos", windows))]
mod agent_session;
#[cfg(any(target_os = "macos", windows))]
mod app;
#[cfg(any(target_os = "macos", windows))]
mod links;
#[cfg(any(target_os = "macos", windows))]
mod menu;
#[cfg(any(target_os = "macos", windows))]
mod menu_lists;
#[cfg(any(target_os = "macos", windows))]
mod net;
#[cfg(any(target_os = "macos", windows))]
mod page_tools;
#[cfg(any(target_os = "macos", windows))]
mod person;
#[cfg(any(target_os = "macos", windows))]
mod platform;
#[cfg(test)]
#[cfg(any(target_os = "macos", windows))]
mod profile_tests;
#[cfg(any(target_os = "macos", windows))]
mod replies;
mod script;
mod script_transport;
#[cfg(any(target_os = "macos", windows))]
mod timers;
#[cfg(any(target_os = "macos", windows))]
mod titles;
#[cfg(any(target_os = "macos", windows))]
mod ui;
#[cfg(test)]
#[cfg(target_os = "macos")]
mod update_flow_tests;
#[cfg(any(target_os = "macos", windows))]
mod updater;
#[cfg(any(target_os = "macos", windows))]
mod vault;
#[cfg(any(windows, test))]
mod win_accel;
#[cfg(any(target_os = "macos", windows))]
mod wiring;
#[cfg(any(target_os = "macos", windows))]
mod world_args;

#[cfg(any(target_os = "macos", windows))]
use std::process::ExitCode;
#[cfg(any(target_os = "macos", windows))]
use std::sync::Arc;

#[cfg(any(target_os = "macos", windows))]
use emblem_engine::{Engine, Registry, WebEngine as _, WebEvent, cmds};
#[cfg(any(target_os = "macos", windows))]
use emblem_primitives::World;
#[cfg(any(target_os = "macos", windows))]
use gpui::{App, AppContext as _};
#[cfg(any(target_os = "macos", windows))]
use serde_json::json;

#[cfg(any(target_os = "macos", windows))]
use crate::app::Browser;
#[cfg(any(target_os = "macos", windows))]
use crate::platform::sys::{safari, trampoline};
#[cfg(any(target_os = "macos", windows))]
use crate::platform::{DownloadSetup, EventSink, PageEngine};
#[cfg(any(target_os = "macos", windows))]
use crate::wiring::{AppWeb, OpenError, Profile, SystemClock, log};

#[cfg(any(target_os = "macos", windows))]
fn main() -> ExitCode {
    // 1. Both sinks: the first call wins, and nothing else sets them.
    trampoline::set_sink(wiring::log_panic);
    crate::platform::set_web_panic_sink(wiring::log_panic);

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
    let injected = args.update;
    let initial_links = args.links;

    // 2a. On Windows, show the dedicated "WebView2 Runtime missing" window before touching profiles
    // if Microsoft Edge WebView2 Runtime is not installed on this machine (P7 W1).
    #[cfg(windows)]
    if crate::platform::webview2_missing() {
        log("Microsoft Edge WebView2 Runtime is not installed");
        gpui_platform::application()
            .with_assets(ui::icons::Assets)
            .run(|cx: &mut App| {
                trampoline::guard(|| {
                    if let Err(why) = ui::wv2_missing::open(cx) {
                        log(&format!("cannot open fallback window: {why}"));
                        std::process::exit(1);
                    }
                    cx.activate(true);
                });
            });
        return ExitCode::SUCCESS;
    }

    // 2b. A staged update is swapped in before anything else is opened (no window, no profile):
    // the real world and an installed bundle only (R9), with the blueprint's feed and key filled in.
    // It never restarts a running session: this is the launch.
    if let Ok(home) = wiring::home() {
        let exe = std::env::current_exe().ok();
        let again: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
        match updater::apply_at_launch(
            &world,
            exe.as_deref(),
            &home,
            emblem_blueprint::FEED_URL,
            emblem_blueprint::UPDATE_KEY,
            &again,
        ) {
            // Nothing staged, or another Emblem has the profile (the normal start below then brings
            // that one to the front).
            updater::Launch::Start | updater::Launch::InUse => {}
            updater::Launch::Refused { build, why } => {
                log(&format!(
                    "update {build} was not installed: {}",
                    why.sentence()
                ));
            }
            // The profile's lock was released before the new app was opened.
            updater::Launch::Installed {
                build,
                target,
                opened,
            } => {
                if opened {
                    log(&format!(
                        "update {build} installed; the new Emblem opens when this one has gone"
                    ));
                } else {
                    log(&format!(
                        "update {build} installed, but the new Emblem could not be opened; open {} again",
                        target.display()
                    ));
                }
                return ExitCode::SUCCESS;
            }
        }
    }

    // 3 to 5.
    let profile = match wiring::open_profile_current(&world, &SystemClock) {
        Ok(profile) => profile,
        Err(OpenError::Locked(dir)) => {
            // The Emblem that holds this world wrote its pid next to the store.
            let pid = wiring::read_pid_file(&dir);
            #[cfg(windows)]
            let forwarded = pid.is_some_and(|p| {
                !initial_links.is_empty()
                    && crate::platform::sys::single_instance::forward_links(p, &initial_links)
            });
            #[cfg(not(windows))]
            let forwarded = false;
            let shown = pid.is_some_and(crate::platform::sys::activate_pid);
            log(&format!(
                "Emblem is already running for world {}{}{}",
                world_name(&world),
                if forwarded { "; sent link(s)" } else { "" },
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

    // Start WebView2 environment creation (and, when launch opens a web page, its first controller)
    // before GPUI initializes DirectX/shaders so `msedgewebview2.exe` boots in parallel with GPUI
    // startup (Issue #53). Blank / Welcome / internal launches pass `None` (R1: zero web views).
    #[cfg(windows)]
    {
        let warm_store = wiring::startup_warm_store(
            &profile.settings,
            &profile.profiles,
            &profile.part,
            !links::openable(&initial_links).is_empty(),
        );
        crate::platform::prewarm_web_engine(&profile.dir, warm_store.as_ref());
    }

    // Links and HTML files other apps open in Emblem (it is a web browser to macOS and Windows):
    // callbacks have no app context, so they only queue the text; `links::consume` opens the tabs.
    let (links_in, links_out) = futures::channel::mpsc::unbounded::<Vec<String>>();
    #[cfg(windows)]
    let _win_link_receiver =
        crate::platform::sys::single_instance::LinkReceiver::new(move |urls| {
            let _gone = links_in.unbounded_send(urls);
        });
    let application = gpui_platform::application().with_assets(ui::icons::Assets);
    #[cfg(target_os = "macos")]
    application.on_open_urls(move |urls| {
        let _gone = links_in.unbounded_send(urls);
    });
    application.run(move |cx: &mut App| {
        trampoline::guard(|| {
            if let Err(why) = start(
                &world,
                profile,
                injected,
                initial_links,
                Some(links_out),
                cx,
            ) {
                log(&format!("cannot start: {why}"));
                std::process::exit(1);
            }
        });
    });
    ExitCode::SUCCESS
}

/// The extra Shield rules of a test world (`EMBLEM_TEST_SHIELD_EXTRA`); none in the real world,
/// whatever the environment says (R9).
#[cfg(any(target_os = "macos", windows))]
fn test_shield_extra(world: &World) -> Vec<emblem_domain::shield::Rule> {
    if !world.is_test() {
        return Vec::new();
    }
    std::env::var(wiring::TEST_SHIELD_EXTRA)
        .map(|v| wiring::test_shield_extra(&v))
        .unwrap_or_default()
}

#[cfg(any(target_os = "macos", windows))]
fn world_name(world: &World) -> &str {
    match world {
        World::Real => "Emblem",
        World::Named(name) => name.as_str(),
    }
}

/// The queue of links other apps asked Emblem to open (`links`).
#[cfg(any(target_os = "macos", windows))]
type Links = Option<futures::channel::mpsc::UnboundedReceiver<Vec<String>>>;

/// Steps 6 to 12, and the window.
#[cfg(any(target_os = "macos", windows))]
fn start(
    world: &World,
    profile: Profile,
    injected: Option<world_args::UpdateInjection>,
    initial_links: Vec<String>,
    links: Links,
    cx: &mut App,
) -> Result<(), String> {
    #[cfg(not(windows))]
    let _ = initial_links;
    // Read before the profile is taken apart into the state and the host (`wiring::launch`).
    let startup_notice = ui::notice::with_profile_fallback(
        ui::notice::startup_with_curtain(
            &profile.read_only,
            profile.part.bookmarks_outcome,
            &profile.part.curtain,
        ),
        profile.fell_back.as_ref().map(|(id, _)| {
            profile
                .profiles
                .get(id)
                .map_or(id.as_str(), |p| p.name.as_str())
        }),
    );
    let announced = ui::notice::announced(&profile.read_only);
    // The socket also opens for Agent access (ADR-010): agents then need an approved session.
    let script_on = script::allowed(
        world,
        profile.settings.script_socket || profile.settings.agent_access,
    );
    let profile_dir = profile.dir.clone();
    // The first download id the web engine hands out: after the ones the open profile has.
    let first_download_id =
        emblem_domain::Downloads::restored(profile.part.downloads.clone()).next_id();

    // Updates (F15): on only with a feed and a key (the blueprint's, in the real world and an
    // installed bundle; a debug build's test world has its own). Otherwise nothing runs (R6).
    let exe = std::env::current_exe().ok();
    let bundle = exe
        .as_deref()
        .filter(|e| world_args::is_installed_app(e))
        .and_then(crate::platform::sys::relaunch::bundle_path)
        .and_then(|b| updater::bundle_facts(&b));
    let os = crate::platform::sys::os::os_version().unwrap_or(emblem_domain::update::OsVersion {
        major: 0,
        minor: 0,
        patch: 0,
    });
    let setup = updater::plan(&updater::Inputs {
        world,
        feed: emblem_blueprint::FEED_URL,
        key: emblem_blueprint::UPDATE_KEY,
        bundle,
        injected: injected.as_ref(),
        os,
        fallback_version: env!("CARGO_PKG_VERSION"),
        can_apply: updater::can_apply_here(world, exe.as_deref()),
    });
    if let Some(problem) = setup.problem {
        log(&format!("updates are off: {problem}"));
    }
    if setup.config.is_some() && !setup.apply_here {
        // Said once, at launch: Settings says it too, and nothing is downloaded.
        log(&format!(
            "updates: this copy of Emblem cannot update itself (it or its folder is not one this user can change: {}); \
             a newer version is shown but never downloaded",
            exe.as_deref()
                .and_then(crate::platform::sys::relaunch::bundle_path)
                .map_or_else(String::new, |b| b.display().to_string())
        ));
    }
    let update_runtime = setup.config.clone().map(|config| {
        Arc::new(updater::Runtime::new(
            config,
            setup.running.clone(),
            crate::platform::sys::staged::updates_dir(&profile_dir),
        ))
    });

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
    })
    .with_updates(update_runtime);
    // Titles are let through at most every `titles::WINDOW` per tab (F-4); every other event as
    // it comes.
    let sink: EventSink = titles::gate(Arc::new(move |e| {
        // Err only once the browser (the receiver) is gone, at shutdown.
        let _gone = events_in.unbounded_send(e);
    }));
    let home = wiring::home().map_err(|_| "HOME is not set".to_owned())?;
    let download_setup = DownloadSetup {
        dir: wiring::downloads_dir(&home, world, &profile_dir),
        first_id: first_download_id,
    };
    let wk = PageEngine::new(
        world,
        profile_dir.clone(),
        safari_version,
        sink,
        download_setup,
    )
    .map_err(|e| e.to_string())?;
    let caps = wk.capabilities();

    // 6, 7. The browser's own facts, then the open profile's data put in the way a switch puts it
    // (`wiring::launch`, which the tests call too), so launch and switch cannot drift apart.
    let wiring::Launch {
        state,
        session,
        mut host,
    } = wiring::launch(
        profile,
        wiring::LaunchFacts {
            world_is_test: world.is_test(),
            kill_for_test: caps.kill_for_test,
            sheets_missing: !caps.host_style_sheets,
            pip_missing: !caps.pip,
            has_inspector: caps.inspector,
            has_sign_in_forms: caps.sign_in_forms,
            reader_missing: !caps.isolated_world,
            content_rules_missing: !caps.content_rules,
            can_clear_site_data: caps.clear_data,
            shield_test_extra: test_shield_extra(world),
            update: emblem_domain::update::UpdateRuntime {
                running: setup.running,
                config: setup.config,
                apply_here: setup.apply_here,
                ..emblem_domain::update::UpdateRuntime::default()
            },
        },
    );
    let registry = Registry::build(cmds::all()).map_err(|e| e.to_string())?;
    // Several windows (#29): drawn on the Mac; on Windows the app shows one (parity `G-18`).
    let mut state = state;
    state.windows.host = cfg!(target_os = "macos");
    let engine = Engine::new(registry, state, Arc::new(SystemClock))
        .with_stopwatch(Arc::new(wiring::InstantStopwatch));
    // The launch notice says these kinds are not saved: a dropped record of one is no news.
    host.announce(&announced);
    // P4: the forms script follows the `passwords` flag from the first view on (with it off, no
    // view gets it); a change later comes as `Effect::SetFormsEnabled`.
    let mut wk = wk;
    wk.set_forms_enabled(engine.snapshot().settings.flags.passwords);
    // The agent's frame script too, for the whole run: the socket opens only at launch.
    wk.set_agent_access(engine.snapshot().settings.agent_access);
    #[cfg(windows)]
    let (win_flags, mut win_accel_rx) = {
        let flags = std::rc::Rc::new(std::cell::RefCell::new(
            engine.snapshot().settings.flags.clone(),
        ));
        let (accel_tx, accel_rx) = futures::channel::mpsc::unbounded::<win_accel::AccelAction>();
        let keymap = emblem_blueprint::Keymap::default().for_pc();
        let flags_read = std::rc::Rc::clone(&flags);
        wk.set_accelerator_handler(Box::new(move |key| {
            let current = flags_read.borrow();
            if let Some(action) =
                win_accel::match_key(&keymap, &current, key.vk, key.ctrl, key.alt, key.shift)
            {
                let _gone = accel_tx.unbounded_send(action);
                true
            } else {
                false
            }
        }));
        (flags, accel_rx)
    };
    // The vault of this world (`vault::backend::for_world`): the login keychain for the real
    // world, a file keychain for a test world, opened by the first vault call (none with the
    // flag off).
    let vault = vault::effects::VaultCtx::new(vault::backend::for_world(world, &profile_dir));
    let browser = cx.new(|cx| {
        Browser::new(engine, AppWeb::new(wk), host, net, events_out, cx)
            .with_vault(vault)
            .with_restart(updater::Restart::of(
                exe.as_deref(),
                std::env::args_os().skip(1).collect(),
            ))
    });
    // Links and HTML files other apps open in Emblem become new tabs as they arrive.
    if let Some(links) = links {
        links::consume(links, &browser, cx);
    }

    #[cfg(windows)]
    {
        use futures::StreamExt as _;
        let flags_write = std::rc::Rc::clone(&win_flags);
        cx.observe(&browser, move |b, cx| {
            trampoline::guard(|| {
                crate::platform::sys::host_view::note_paint_activity();
                *flags_write.borrow_mut() = b.read(cx).state().settings.flags.clone();
            });
        })
        .detach();
        let accel_browser = browser.downgrade();
        cx.spawn(async move |cx: &mut gpui::AsyncApp| {
            while let Some(action) = win_accel_rx.next().await {
                let Some(b) = accel_browser.upgrade() else {
                    break;
                };
                cx.update(|cx| {
                    trampoline::guard(|| app::run_win_accel(&b, action, cx));
                });
            }
        })
        .detach();
    }

    // What could not be read (or was mended) is said once, in the notice bar.
    if let Some(notice) = startup_notice {
        app::with_browser(&browser, cx, |b, cx| b.show_notice(notice, cx));
    }

    // 8, 9. The hidden items go to the web engine before the first page loads (`curtain.sync`), so
    // a restored page is hidden at its first paint.
    app::with_browser(&browser, cx, |b, cx| {
        b.internal("shield.install", json!({}), cx);
        b.internal("curtain.sync", json!({}), cx);
        // The daily check: one one-shot timer, only with a feed and a key (R6).
        b.internal("update.start", json!({}), cx);
        let restored = b.internal(
            "session.restore",
            wiring::restore_params(session.as_ref()),
            cx,
        );
        // The Welcome page, for a new profile only (issue #4): a normal tab, the marker set as it
        // opens (`wiring::first_run`).
        if let Some((id, params)) = wiring::first_run(b.state(), session.as_ref()) {
            b.ui(id, params, cx);
        }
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
    #[cfg(windows)]
    if !initial_links.is_empty() {
        links::open_initial(&initial_links, &browser, cx);
    }

    // 10 to 12.
    app::install_keys_and_menus(&browser, cx);
    app::with_browser(&browser, cx, |b, cx| {
        b.watch_memory_pressure(cx);
        b.watch_away(cx);
        timers::start_tick(cx);
    });

    // 13. The script socket (a named pipe on Windows).
    if script_on {
        let (events_in, events) = futures::channel::mpsc::unbounded::<script::Event>();
        let forward: script::Forward = Arc::new(move |e| events_in.unbounded_send(e).is_ok());
        // The per-user temporary folder, asked only if the socket cannot go in the profile
        // folder: `$TMPDIR`, else what the system names, else none (never a shared `/tmp`).
        let tmp = || {
            emblem_store::socket_tmp_dir(
                std::env::var_os("TMPDIR").as_deref(),
                crate::platform::sys::user_temp_dir,
            )
        };
        match script::open(world, script_on, &profile_dir, &tmp, forward) {
            Ok(Some(server)) => {
                log(&format!("script socket: {}", server.path().display()));
                app::with_browser(&browser, cx, |b, cx| {
                    b.serve_script(server, events, cx);
                });
            }
            Ok(None) => {}
            Err(e) => log(&format!("script socket: {e}")),
        }
    }

    ui::windows::open_all(&browser, cx)?;
    cx.activate(true);
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn main() -> std::process::ExitCode {
    eprintln!("Emblem is not built for this operating system yet");
    std::process::ExitCode::from(2)
}
