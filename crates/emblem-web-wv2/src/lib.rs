#![cfg(windows)]
//! `emblem-web-wv2` (L5): the Windows web engine (`WebEngine`) over Microsoft Edge WebView2
//! (`webview2-com`, ADR-007).
//!
//! Layer rules: ADR-001 "Crate tree", ADR-007; checked by `cargo xtask verify` (`layers`, `unsafe`).
//! L5 crates never depend on each other; `emblem-web-wv2` shares only `windows::Win32::Foundation::HWND`
//! with `emblem-sys-win` through `apps/emblem`.

mod agent;
mod agent_diag;
mod cdp;
pub mod collect;
pub mod context_menu;
pub mod dialog;
pub mod download;
pub mod env;
pub mod erase;
pub mod find;
pub mod gesture;
mod later;
mod live_work;
pub mod nav;
mod permissions;
pub mod pip;
pub mod popup;
pub mod scroll;
pub mod snapshot;
mod view;
pub mod wv;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use emblem_domain::downloads::keep::{self, KeepView};
use emblem_domain::vault::Site;
use emblem_engine::{Capabilities, Effect, WebEngine, WebError, WebEvent};
use emblem_primitives::{
    DownloadId, HoldId, Secret, SiteUrl, StoreKey, SurfaceId, TabId, Username, World,
};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Controller, ICoreWebView2Environment,
};
use windows::Win32::Foundation::HWND;

use crate::dialog::Desk;
use crate::download::Downloads;
use crate::erase::Erasures;
use crate::popup::{Gone, PopupHandoff, Popups};
use crate::scroll::ScrollPos;
use crate::view::{
    BrowserExitCallback, ControllerFailedCallback, OpenPendingCallback, PendingOp, View, ViewInner,
    ViewParams, adopt_ready_controller, attach_controller, close_controller,
    create_controller_on_parking, pump_messages_until,
};

/// Where the web engine sends its events (called on the UI thread).
pub type EventSink = Box<dyn Fn(WebEvent)>;

pub(crate) type Events = Rc<dyn Fn(WebEvent)>;

/// Accelerator key pressed while WebView2 holds keyboard focus (Plan Decision 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceleratorKey {
    pub vk: u32,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// Callback invoked before a WebView2 page receives a Ctrl/Alt/F-key shortcut. Return `true` to
/// swallow the key (`put_Handled(true)`) and dispatch it in GPUI.
pub type AcceleratorHandler = Box<dyn Fn(AcceleratorKey) -> bool>;
pub(crate) type AcceleratorSlot = Rc<RefCell<Option<AcceleratorHandler>>>;

/// Callback invoked when a WebView2 page takes keyboard focus (Plan Decision 8: Windows twin of
/// `HostView::on_page_click`).
pub type FocusHandler = Box<dyn Fn(SurfaceId)>;
pub(crate) type FocusSlot = Rc<RefCell<Option<FocusHandler>>>;

/// Callback invoked when an HTML element inside a WebView2 surface enters (`true`) or leaves
/// (`false`) DOM fullscreen (`ICoreWebView2::add_ContainsFullScreenElementChanged`).
pub type FullscreenHandler = Box<dyn Fn(SurfaceId, bool)>;
pub(crate) type FullscreenSlot = Rc<RefCell<Option<FullscreenHandler>>>;

/// Callback that draws a page's right-click menu and answers it (`context_menu`, #154). Without one,
/// WebView2 shows its own menu.
pub type ContextMenuHandler = Box<dyn Fn(context_menu::PageMenu)>;
pub(crate) type ContextMenuSlot = Rc<RefCell<Option<ContextMenuHandler>>>;

/// Is the key event of time `time` one that an agent pressed (mirrors `emblem_web_wk::is_agent_key`)?
/// Never here: an agent's keys go to the page through the DevTools protocol and do not come back to
/// the app.
pub fn is_agent_key(_time: f64) -> bool {
    false
}

/// Download setup handed in at launch (mirrors `emblem_web_wk::DownloadSetup`).
#[derive(Debug, Clone)]
pub struct DownloadSetup {
    pub dir: PathBuf,
    pub first_id: DownloadId,
}

/// Maximum time a retiring sleeping view may stay alive waiting for its isolated scroll read
/// before forced cleanup on the next engine tick (G-08).
const RETIRE_TIMEOUT: Duration = Duration::from_secs(2);

/// Saved state of a sleeping tab (`DestroyView { snapshot: true }`) kept in memory until
/// `RestoreView` wakes it (or `DestroyView { snapshot: false }` / `EraseStore` forgets it).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Nap {
    id: u64,
    url: Option<SiteUrl>,
    private: bool,
    store: StoreKey,
    scroll: Option<ScrollPos>,
}

/// Sleeping view kept briefly detached/hidden while its async isolated scroll capture completes.
struct RetiringView {
    tab: TabId,
    store: StoreKey,
    started: Instant,
    view: View,
}

enum EnvState {
    Creating {
        generation: u64,
        waiting: Vec<Weak<RefCell<ViewInner>>>,
    },
    Ready {
        generation: u64,
        env: ICoreWebView2Environment,
    },
    /// Browser process exited; the next `CreateView` / `Reload` recreates the environment once.
    NeedsRestart {
        next_generation: u64,
    },
    Failed(String),
}

impl EnvState {
    fn current_generation(&self) -> u64 {
        match self {
            EnvState::Creating { generation, .. } | EnvState::Ready { generation, .. } => {
                *generation
            }
            EnvState::NeedsRestart { next_generation } => *next_generation,
            EnvState::Failed(_) => 0,
        }
    }
}

/// Starts asynchronous WebView2 environment creation for `generation` and attaches any views
/// queued while creation was in flight.
fn start_environment(
    profile_dir: &Path,
    env_state: &Rc<RefCell<EnvState>>,
    generation: u64,
) -> Result<(), WebError> {
    let env_for_cb = Rc::clone(env_state);
    env::create_environment(profile_dir, move |result| {
        let waiting = {
            let mut state = env_for_cb.borrow_mut();
            let waiting = match &mut *state {
                EnvState::Creating {
                    generation: g,
                    waiting,
                } if *g == generation => std::mem::take(waiting),
                _ => return,
            };
            match result {
                Ok(environment) => {
                    *state = EnvState::Ready {
                        generation,
                        env: environment,
                    };
                }
                Err(msg) => {
                    wv::report(&msg);
                    *state = EnvState::Failed(msg);
                }
            }
            waiting
        };
        let ready_env = match &*env_for_cb.borrow() {
            EnvState::Ready { generation: g, env } if *g == generation => Some(env.clone()),
            _ => None,
        };
        if let Some(environment) = ready_env {
            for weak in waiting {
                if let Some(rc) = weak.upgrade() {
                    attach_controller(&rc, &environment);
                }
            }
        }
    })
    .map_err(WebError::new)
}

/// Optional launch-time pre-warmed controller for the first web tab (Issue #53).
/// Only started when the caller knows launch will immediately create a non-private web view for
/// `store` (command-line URL or restored non-blank web tab), keeping blank/internal launches at
/// zero WebView2 processes (R1).
enum WarmSpare {
    Creating {
        store: StoreKey,
        waiting: Option<Weak<RefCell<ViewInner>>>,
    },
    Ready {
        store: StoreKey,
        controller: ICoreWebView2Controller,
    },
    Consumed,
}

fn discard_warm_spare(spare: &Rc<RefCell<WarmSpare>>) {
    let old = std::mem::replace(&mut *spare.borrow_mut(), WarmSpare::Consumed);
    if let WarmSpare::Ready { controller, .. } = old {
        close_controller(controller);
    }
}

fn discard_warm_spare_if_store(spare: &Rc<RefCell<WarmSpare>>, key: &StoreKey) {
    let matches = match &*spare.borrow() {
        WarmSpare::Creating { store, .. } | WarmSpare::Ready { store, .. } => store == key,
        WarmSpare::Consumed => false,
    };
    if matches {
        discard_warm_spare(spare);
    }
}

fn start_warm_spare(
    env: &ICoreWebView2Environment,
    store: StoreKey,
    spare: &Rc<RefCell<WarmSpare>>,
) {
    *spare.borrow_mut() = WarmSpare::Creating {
        store: store.clone(),
        waiting: None,
    };
    let spare_cb = Rc::clone(spare);
    let env_cb = env.clone();
    let started =
        create_controller_on_parking(env, &store, false, None, move |result, controller| {
            enum Action {
                Attach(Rc<RefCell<ViewInner>>, ICoreWebView2Controller),
                Close(ICoreWebView2Controller),
                Report(String),
                None,
            }
            let action = {
                let mut guard = spare_cb.borrow_mut();
                match (&mut *guard, result, controller) {
                    (WarmSpare::Creating { store, waiting }, Ok(()), Some(ctrl)) => {
                        if let Some(weak) = waiting.take() {
                            *guard = WarmSpare::Consumed;
                            if let Some(rc) = weak.upgrade() {
                                Action::Attach(rc, ctrl)
                            } else {
                                Action::Close(ctrl)
                            }
                        } else {
                            let store = store.clone();
                            *guard = WarmSpare::Ready {
                                store,
                                controller: ctrl,
                            };
                            Action::None
                        }
                    }
                    (WarmSpare::Creating { .. }, Err(e), _) => {
                        *guard = WarmSpare::Consumed;
                        Action::Report(format!("CreateCoreWebView2Controller (warm) failed: {e}"))
                    }
                    (WarmSpare::Creating { .. }, Ok(()), None) => {
                        *guard = WarmSpare::Consumed;
                        Action::Report(
                            "CreateCoreWebView2Controller (warm) returned null".to_owned(),
                        )
                    }
                    (_, _, Some(ctrl)) => Action::Close(ctrl),
                    (_, _, None) => Action::None,
                }
            };
            match action {
                Action::Attach(rc, ctrl) => adopt_ready_controller(&rc, &env_cb, ctrl),
                Action::Close(ctrl) => close_controller(ctrl),
                Action::Report(msg) => wv::report(&msg),
                Action::None => {}
            }
        });
    if !started {
        *spare.borrow_mut() = WarmSpare::Consumed;
    }
}

struct PrewarmedEnv {
    profile_dir: PathBuf,
    env_state: Rc<RefCell<EnvState>>,
    spare: Rc<RefCell<WarmSpare>>,
    erasures: Erasures,
}

thread_local! {
    /// Optional UI-thread pre-warmed WebView2 environment (and first controller when launch will
    /// open a web page) started before GPUI finishes initializing DirectX/shaders so
    /// `msedgewebview2.exe` boots in parallel with GPUI (Issue #53).
    static PREWARMED_ENV: RefCell<Option<PrewarmedEnv>> = const { RefCell::new(None) };
}

/// Starts asynchronous WebView2 environment creation early on the UI thread (before GPUI
/// initializes DirectX and opens the window) so WebView2 boots in parallel with GPUI.
///
/// When `warm_store` is `Some(store)` (i.e. launch is opening a command-line URL or restoring a
/// selected non-blank web tab), briefly pumps STA messages (~8 ms, capped at 60 ms) for the
/// environment handle and immediately kicks off one controller on the hidden `HWND_MESSAGE`
/// parking window so `msedgewebview2.exe` boots concurrently with GPUI's DirectX setup. When
/// `warm_store` is `None` (blank New Tab, Welcome, or internal page), no controller or WebView2
/// browser process is spawned (R1).
///
/// Sweeps any pending profile erasures first (Plan Decision 9). Consumed automatically by
/// [`WvEngine::new`] when called for the same `profile_dir`.
pub fn prewarm_environment(profile_dir: &Path, warm_store: Option<&StoreKey>) {
    if env::runtime_version().is_none() {
        return;
    }
    let already_matches = PREWARMED_ENV.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|pre| pre.profile_dir == profile_dir)
    });
    if already_matches {
        return;
    }
    clear_prewarmed_environment();
    let erasures = Erasures::sweep_at_start(profile_dir.to_path_buf());
    let env_state = Rc::new(RefCell::new(EnvState::Creating {
        generation: 1,
        waiting: Vec::new(),
    }));
    let spare = Rc::new(RefCell::new(WarmSpare::Consumed));
    if start_environment(profile_dir, &env_state, 1).is_ok() {
        if let Some(store) = warm_store {
            pump_messages_until(Duration::from_millis(60), || {
                !matches!(&*env_state.borrow(), EnvState::Creating { .. })
            });
            let ready_env = match &*env_state.borrow() {
                EnvState::Ready { env, .. } => Some(env.clone()),
                _ => None,
            };
            if let Some(environment) = ready_env {
                start_warm_spare(&environment, store.clone(), &spare);
            }
        }
        PREWARMED_ENV.with(|slot| {
            *slot.borrow_mut() = Some(PrewarmedEnv {
                profile_dir: profile_dir.to_path_buf(),
                env_state,
                spare,
                erasures,
            });
        });
    }
}

type PrewarmedParts = (Rc<RefCell<EnvState>>, Rc<RefCell<WarmSpare>>, Erasures);

fn take_prewarmed_environment(profile_dir: &Path) -> Option<PrewarmedParts> {
    PREWARMED_ENV.with(|slot| {
        let matches = slot
            .borrow()
            .as_ref()
            .is_some_and(|pre| pre.profile_dir == profile_dir);
        if matches {
            slot.borrow_mut()
                .take()
                .map(|pre| (pre.env_state, pre.spare, pre.erasures))
        } else {
            None
        }
    })
}

fn clear_prewarmed_environment() {
    PREWARMED_ENV.with(|slot| {
        if let Some(pre) = slot.borrow_mut().take() {
            discard_warm_spare(&pre.spare);
            *pre.env_state.borrow_mut() = EnvState::Failed("shutdown".to_owned());
        }
    });
}

/// Declares the exact WebView2 engine capabilities for `world`.
///
/// Full struct literal (never `..Default::default()`, per P7 plan): any capability added on the
/// Mac line fails to compile here until explicitly decided.
pub(crate) fn capabilities_for(world: &World) -> Capabilities {
    Capabilities {
        engine: emblem_engine::EngineKind::WebView2,
        content_rules: false,
        user_scripts_at_start: false,
        isolated_world: false,
        session_state: false,
        kill_for_test: world.is_test(),
        host_style_sheets: false,
        pip: true,
        inspector: false,
        sign_in_forms: false,
        passkeys: false,
        // Mapping a page and acting in it: in every world. A flag says what this engine can do;
        // who may use it on the real profile is `Engine::gates` (ADR-010: Agent access on, a
        // session the person approved, its mode, the site's grant) and `engine::confirm` (submits,
        // passwords, high-risk sites). `real_profile_tests` holds the two together.
        agent_snapshot: true,
        agent_frames: true,
        agent_trusted_input: true,
        agent_js_input: true,
        // Test worlds only until the owner decides (ADR-009): the second locks in `apply`
        // (`AgentNetworkBody`, `AgentStorage`) and `agent_diag` say the same.
        agent_screenshot_marks: world.is_test(),
        agent_network_bodies: world.is_test(),
        agent_console_native: world.is_test(),
        // #114: sound from WebView2 itself, a capture from its permission request, text and floating
        // videos by asking the page (`live_work`).
        live_work: true,
        // #6: `ICoreWebView2_8::IsMuted`, the interface that also tells of sound.
        mute: true,
        // #8: not built here yet (parity G-17).
        clear_data: false,
    }
}

/// The Windows web engine (`WebEngine` over WebView2).
pub struct WvEngine {
    world: World,
    profile_dir: PathBuf,
    downloads: Rc<Downloads>,
    events: Events,
    env: Rc<RefCell<EnvState>>,
    spare: Rc<RefCell<WarmSpare>>,
    views: Rc<RefCell<BTreeMap<TabId, View>>>,
    naps: Rc<RefCell<BTreeMap<TabId, Nap>>>,
    retiring: Rc<RefCell<BTreeMap<u64, RetiringView>>>,
    next_nap_id: u64,
    erasures: Erasures,
    desk: Rc<Desk>,
    popups: Rc<Popups>,
    /// Views that went (a tab closed, a pop-up never adopted) but still own a download: hidden,
    /// never placed, sending no events, destroyed once their downloads end (#115, #84;
    /// `keep::MAX_KEEPERS` at most). WebView2 stops the downloads of a view that closes.
    keepers: Vec<View>,
    on_accel: AcceleratorSlot,
    on_focus: FocusSlot,
    on_fullscreen: FullscreenSlot,
    on_context_menu: ContextMenuSlot,
    on_browser_exit: BrowserExitCallback,
    on_controller_failed: ControllerFailedCallback,
    open_pending: OpenPendingCallback,
    caps: Capabilities,
}

impl WvEngine {
    /// Starts the Windows WebView2 engine for `world` with user-data folder
    /// `<profile_dir>\WebView2` (ADR-007 §5, R9). Environment creation runs asynchronously on the
    /// UI thread so GPUI paints the window and address field immediately without blocking.
    pub fn new(
        world: &World,
        profile_dir: PathBuf,
        _browser_version: Option<String>,
        events: EventSink,
        downloads: DownloadSetup,
    ) -> Result<WvEngine, WebError> {
        let (env_state, spare, erasures) =
            if let Some(pre) = take_prewarmed_environment(&profile_dir) {
                pre
            } else {
                if env::runtime_version().is_none() {
                    return Err(WebError::new(
                        "Microsoft Edge WebView2 Runtime is not installed",
                    ));
                }
                // Sweep any profile folders left queued for deletion before WebView2 opens its
                // user-data folder (Plan Decision 9).
                let erasures = Erasures::sweep_at_start(profile_dir.clone());
                let env_state = Rc::new(RefCell::new(EnvState::Creating {
                    generation: 1,
                    waiting: Vec::new(),
                }));
                start_environment(&profile_dir, &env_state, 1)?;
                (
                    env_state,
                    Rc::new(RefCell::new(WarmSpare::Consumed)),
                    erasures,
                )
            };

        let events: Events = Rc::from(events);
        let views: Rc<RefCell<BTreeMap<TabId, View>>> = Rc::new(RefCell::new(BTreeMap::new()));
        let desk = Rc::new(Desk::default());
        let popups = Rc::new(Popups::new());
        let downloads = Downloads::new(downloads, Rc::clone(&events), Rc::downgrade(&desk));
        let on_accel: AcceleratorSlot = Rc::default();
        let on_focus: FocusSlot = Rc::default();
        let on_fullscreen: FullscreenSlot = Rc::default();
        let on_context_menu: ContextMenuSlot = Rc::default();

        let env_for_exit = Rc::downgrade(&env_state);
        let spare_for_exit = Rc::downgrade(&spare);
        let views_for_exit = Rc::downgrade(&views);
        let popups_for_exit = Rc::downgrade(&popups);
        let events_for_exit = Rc::clone(&events);
        let on_browser_exit: BrowserExitCallback = Rc::new(move |failed_gen: u64| {
            let Some(env_rc) = env_for_exit.upgrade() else {
                return;
            };
            let transitioned = {
                let mut state = env_rc.borrow_mut();
                match *state {
                    EnvState::Ready { generation, .. } | EnvState::Creating { generation, .. }
                        if generation == failed_gen =>
                    {
                        *state = EnvState::NeedsRestart {
                            next_generation: generation.saturating_add(1),
                        };
                        true
                    }
                    _ => false,
                }
            };
            if !transitioned {
                return;
            }
            if let Some(spare_rc) = spare_for_exit.upgrade() {
                discard_warm_spare(&spare_rc);
            }
            if let Some(popups_rc) = popups_for_exit.upgrade() {
                popups_rc.clear_all();
            }
            let crashed_tabs: Vec<TabId> = views_for_exit
                .upgrade()
                .map(|views_rc| {
                    views_rc
                        .borrow()
                        .iter()
                        .filter_map(|(&tab, view)| {
                            (view.env_generation() == failed_gen && view.mark_crashed())
                                .then_some(tab)
                        })
                        .collect()
                })
                .unwrap_or_default();
            for tab in crashed_tabs {
                events_for_exit(WebEvent::ContentCrashed { tab });
            }
        });

        let on_controller_failed: ControllerFailedCallback = {
            let env_for_fail = Rc::downgrade(&env_state);
            let spare_for_fail = Rc::downgrade(&spare);
            let profile_dir_fail = profile_dir.clone();
            Rc::new(
                move |failed_gen: u64, weak_view: Weak<RefCell<ViewInner>>| {
                    let Some(env_rc) = env_for_fail.upgrade() else {
                        return;
                    };
                    let Some(view_rc) = weak_view.upgrade() else {
                        return;
                    };
                    if view_rc.borrow().destroyed {
                        return;
                    }
                    enum Next {
                        Start(u64),
                        Attach(u64, ICoreWebView2Environment),
                        Wait(u64),
                        None,
                    }
                    let next = {
                        let mut state = env_rc.borrow_mut();
                        match &mut *state {
                            EnvState::Ready { generation, .. } if *generation == failed_gen => {
                                let next_gen = generation.saturating_add(1);
                                *state = EnvState::Creating {
                                    generation: next_gen,
                                    waiting: vec![weak_view],
                                };
                                Next::Start(next_gen)
                            }
                            EnvState::NeedsRestart { next_generation } => {
                                let next_gen = *next_generation;
                                *state = EnvState::Creating {
                                    generation: next_gen,
                                    waiting: vec![weak_view],
                                };
                                Next::Start(next_gen)
                            }
                            EnvState::Creating {
                                generation,
                                waiting,
                            } => {
                                let g = *generation;
                                waiting.push(weak_view);
                                Next::Wait(g)
                            }
                            EnvState::Ready { generation, env } => {
                                Next::Attach(*generation, env.clone())
                            }
                            EnvState::Failed(_) => Next::None,
                        }
                    };
                    match next {
                        Next::Start(next_gen) => {
                            if let Some(spare_rc) = spare_for_fail.upgrade() {
                                discard_warm_spare(&spare_rc);
                            }
                            view_rc.borrow_mut().env_generation = next_gen;
                            if let Err(e) = start_environment(&profile_dir_fail, &env_rc, next_gen)
                            {
                                wv::report(&format!("environment restart failed: {e}"));
                            }
                        }
                        Next::Attach(next_gen, env) => {
                            view_rc.borrow_mut().env_generation = next_gen;
                            attach_controller(&view_rc, &env);
                        }
                        Next::Wait(next_gen) => {
                            view_rc.borrow_mut().env_generation = next_gen;
                        }
                        Next::None => {}
                    }
                },
            )
        };

        // Weak-capturing factory for `NewWindowRequested` to allocate a pending popup view on the
        // live shared WebView2 environment without holding strong `Rc` cycles.
        let open_pending: OpenPendingCallback = {
            let env_weak = Rc::downgrade(&env_state);
            let desk_weak = Rc::downgrade(&desk);
            let popups_weak = Rc::downgrade(&popups);
            let downloads_weak = Rc::downgrade(&downloads);
            let events_cb = Rc::clone(&events);
            let on_accel_cb = Rc::clone(&on_accel);
            let on_focus_cb = Rc::clone(&on_focus);
            let on_fullscreen_cb = Rc::clone(&on_fullscreen);
            let on_context_menu_cb = Rc::clone(&on_context_menu);
            let on_exit_cb = Rc::clone(&on_browser_exit);
            let on_ctrl_fail_cb = Rc::clone(&on_controller_failed);
            let profile_dir_cb = profile_dir.clone();
            let world_is_test = world.is_test();
            let noop_pending: OpenPendingCallback = Rc::new(|_, _, _, _| None);
            Rc::new(
                move |opener: TabId,
                      private: bool,
                      store: StoreKey,
                      handoff: PopupHandoff|
                      -> Option<SurfaceId> {
                    let env_rc = env_weak.upgrade()?;
                    let popups_rc = popups_weak.upgrade()?;
                    let (generation, ready_env) = match &*env_rc.borrow() {
                        EnvState::Ready { generation, env } => (*generation, env.clone()),
                        _ => return None,
                    };
                    let surface = popups_rc.new_surface();
                    let view = View::new(ViewParams {
                        tab: None,
                        surface,
                        private,
                        store,
                        env_generation: generation,
                        initial_url: None,
                        is_restore: false,
                        restore_scroll: None,
                        popup_handoff: Some(handoff),
                        profile_dir: profile_dir_cb.clone(),
                        events: Rc::clone(&events_cb),
                        on_accel: Rc::clone(&on_accel_cb),
                        on_focus: Rc::clone(&on_focus_cb),
                        on_fullscreen: Rc::clone(&on_fullscreen_cb),
                        on_context_menu: Rc::clone(&on_context_menu_cb),
                        on_browser_exit: Rc::clone(&on_exit_cb),
                        on_controller_failed: Rc::clone(&on_ctrl_fail_cb),
                        open_pending: Rc::clone(&noop_pending),
                        desk: desk_weak.clone(),
                        popups: popups_weak.clone(),
                        downloads: downloads_weak.clone(),
                        agent_diag: world_is_test,
                    })
                    .ok()?;
                    view.attach_environment(&ready_env);
                    popups_rc
                        .insert_pending(surface, opener, view)
                        .then_some(surface)
                },
            )
        };

        let caps = capabilities_for(world);

        Ok(WvEngine {
            world: world.clone(),
            profile_dir,
            downloads,
            events,
            env: env_state,
            spare,
            views,
            naps: Rc::new(RefCell::new(BTreeMap::new())),
            retiring: Rc::new(RefCell::new(BTreeMap::new())),
            next_nap_id: 0,
            erasures,
            desk,
            popups,
            keepers: Vec::new(),
            on_accel,
            on_focus,
            on_fullscreen,
            on_context_menu,
            on_browser_exit,
            on_controller_failed,
            open_pending,
            caps,
        })
    }

    /// Registers the handler called when WebView2 intercepts an accelerator key while focused.
    pub fn set_accelerator_handler(&mut self, handler: AcceleratorHandler) {
        *self.on_accel.borrow_mut() = Some(handler);
    }

    /// Registers the handler called when a WebView2 page takes keyboard focus.
    pub fn set_focus_handler(&mut self, handler: FocusHandler) {
        *self.on_focus.borrow_mut() = Some(handler);
    }

    /// Registers the handler called when an HTML element enters (`true`) or leaves (`false`)
    /// fullscreen inside a WebView2 surface.
    pub fn set_fullscreen_handler(&mut self, handler: FullscreenHandler) {
        *self.on_fullscreen.borrow_mut() = Some(handler);
    }

    /// Registers who draws a page's right-click menu.
    pub fn set_context_menu_handler(&mut self, handler: ContextMenuHandler) {
        *self.on_context_menu.borrow_mut() = Some(handler);
    }

    /// Asks `surface`'s document to exit HTML5 fullscreen (used when switching/closing tabs or
    /// focusing chrome while a video is fullscreen so the page does not stay in DOM fullscreen).
    pub fn exit_fullscreen(&self, surface: SurfaceId) {
        if let Some(view) = self
            .views
            .borrow()
            .values()
            .find(|v| v.surface() == surface)
        {
            view.exit_fullscreen();
        }
    }

    /// Updates the set of sites (registrable domains) allowed to open pop-ups without a gesture
    /// (`Settings::popup_sites`, mirroring `WkEngine::set_popup_sites`).
    pub fn set_popup_sites(&mut self, sites: &BTreeSet<String>) {
        let _changed = self.popups.set_allowed(sites);
    }

    /// Cleanly cancels active downloads, closes all live WebView2 controllers, and releases the
    /// shared environment so `msedgewebview2.exe` flushes and unlocks `<profile_dir>\WebView2`
    /// promptly on app quit instead of waiting for a broken-pipe host-death timeout (Issue #53).
    /// Safe to call twice.
    pub fn shutdown(&mut self) {
        self.downloads.cancel_all();
        self.popups.clear_all();
        for view in std::mem::take(&mut self.keepers) {
            view.destroy();
        }
        discard_warm_spare(&self.spare);
        let retiring = std::mem::take(&mut *self.retiring.borrow_mut());
        for ret in retiring.into_values() {
            ret.view.destroy();
        }
        let views = std::mem::take(&mut *self.views.borrow_mut());
        for view in views.into_values() {
            view.destroy();
        }
        self.naps.borrow_mut().clear();
        *self.env.borrow_mut() = EnvState::Failed("shutdown".to_owned());
        clear_prewarmed_environment();
        view::destroy_parking_hwnd();
    }

    /// The container `HWND` of `surface`, for `HostView::place` (`None` once destroyed).
    pub fn native_view(&self, surface: SurfaceId) -> Option<HWND> {
        self.views
            .borrow()
            .values()
            .find(|v| v.surface() == surface)
            .map(View::hwnd)
            .or_else(|| self.popups.native_view(surface))
    }

    /// The world's profile folder.
    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    /// The world's downloads folder (R9).
    pub fn downloads_dir(&self) -> &Path {
        self.downloads.dir()
    }

    /// Number of downloads currently held (running, paused, failed-resumable, or awaiting dialog).
    /// Used by integration tests and diagnostics (mirrors `WkEngine::downloads_held`).
    #[doc(hidden)]
    pub fn downloads_held(&self) -> usize {
        self.downloads.held()
    }

    /// Number of downloads cancelled because their view hit the per-view cap.
    /// Used by integration tests and diagnostics (mirrors `WkEngine::downloads_refused`).
    #[doc(hidden)]
    pub fn downloads_refused(&self) -> u64 {
        self.downloads.refused()
    }

    /// Number of sleeping views currently retiring while capturing scroll position (used by live
    /// integration tests to await sleep settlement deterministically, G-08).
    #[doc(hidden)]
    pub fn retiring_count(&self) -> usize {
        self.retiring.borrow().len()
    }

    /// Evaluates `script` via CDP `Runtime.evaluate` with `userGesture: true` in a test world only
    /// (R9). Used by live integration tests to exercise user-gesture-gated APIs like HTML5
    /// `requestFullscreen()` without hijacking the desktop cursor.
    #[doc(hidden)]
    pub fn eval_with_gesture_for_test(&self, tab: TabId, script: &str) {
        if !self.world.is_test() {
            return;
        }
        if let Some(view) = self.views.borrow().get(&tab) {
            view.eval_with_gesture_for_test(script);
        }
    }

    /// Is Edge's own download panel open over the page of `tab`? For the live tests.
    #[doc(hidden)]
    pub fn download_panel_open(&self, tab: TabId) -> bool {
        self.views.borrow().get(&tab).is_some_and(View::panel_open)
    }

    /// Does WebView2 say the page of `tab` is muted? `None`: no view, or no answer. For the live
    /// tests.
    #[doc(hidden)]
    pub fn is_muted(&self, tab: TabId) -> Option<bool> {
        self.views.borrow().get(&tab).and_then(View::is_muted)
    }

    /// Password forms flag hook (no-op until W5; `Capabilities::sign_in_forms == false`).
    pub fn set_forms_enabled(&mut self, _on: bool) {}

    /// Settings › Agent access at launch. Nothing to do: no script is put in a page for an agent
    /// here, a tab's frames are asked of WebView2 when they are needed.
    pub fn set_agent_access(&mut self, _on: bool) {}

    /// Vault hold hooks (no-ops until W5 while `sign_in_forms == false`).
    pub fn vault_with_hold<R>(&self, _hold: HoldId, _f: impl FnOnce(&Secret) -> R) -> Option<R> {
        None
    }

    pub fn vault_drop_hold(&mut self, _hold: HoldId) {}

    pub fn vault_fill(
        &self,
        _tab: TabId,
        _site: &Site,
        _user: &Username,
        _secret: Option<&Secret>,
        done: Box<dyn FnOnce(bool)>,
    ) -> Result<(), WebError> {
        done(false);
        Ok(())
    }

    fn ensure_environment_running(&mut self) -> Result<(), WebError> {
        let restart_gen = match &*self.env.borrow() {
            EnvState::NeedsRestart { next_generation } => Some(*next_generation),
            _ => None,
        };
        if let Some(gen_id) = restart_gen {
            *self.env.borrow_mut() = EnvState::Creating {
                generation: gen_id,
                waiting: Vec::new(),
            };
            start_environment(&self.profile_dir, &self.env, gen_id)?;
        }
        Ok(())
    }

    fn reload_view(&mut self, tab: TabId, from_origin: bool) -> Result<(), WebError> {
        self.ensure_environment_running()?;
        let current_gen = self.env.borrow().current_generation();
        let needs_reattach = {
            let views = self.views.borrow();
            let view = views
                .get(&tab)
                .ok_or_else(|| WebError::new(format!("tab {} has no view", tab.0)))?;
            view.env_generation() != current_gen
        };
        if !needs_reattach {
            let op = if from_origin {
                PendingOp::ReloadFromOrigin
            } else {
                PendingOp::Reload
            };
            return self.run_on_view(tab, op);
        }
        let view_inner = {
            let views = self.views.borrow();
            let view = views
                .get(&tab)
                .ok_or_else(|| WebError::new(format!("tab {} has no view", tab.0)))?;
            view.reset_for_new_environment(current_gen);
            Rc::clone(&view.inner)
        };
        let ready_env = {
            let mut state = self.env.borrow_mut();
            match &mut *state {
                EnvState::Creating { waiting, .. } => {
                    waiting.push(Rc::downgrade(&view_inner));
                    None
                }
                EnvState::Ready { env, .. } => Some(env.clone()),
                EnvState::NeedsRestart { .. } => None,
                EnvState::Failed(msg) => return Err(WebError::new(msg.clone())),
            }
        };
        if let Some(environment) = ready_env {
            let views = self.views.borrow();
            if let Some(view) = views.get(&tab) {
                view.attach_environment(&environment);
            }
        }
        Ok(())
    }

    fn drain_retiring(&self, pred: impl Fn(&RetiringView) -> bool) {
        let doomed: Vec<View> = {
            let mut map = self.retiring.borrow_mut();
            let keys: Vec<u64> = map
                .iter()
                .filter_map(|(&id, ret)| pred(ret).then_some(id))
                .collect();
            keys.into_iter()
                .filter_map(|id| map.remove(&id).map(|ret| ret.view))
                .collect()
        };
        for view in doomed {
            view.destroy();
        }
    }

    fn create_view_for(
        &mut self,
        tab: TabId,
        url: Option<SiteUrl>,
        private: bool,
        store: StoreKey,
        is_restore: bool,
        restore_scroll: Option<ScrollPos>,
    ) -> Result<SurfaceId, WebError> {
        self.drain_retiring(|r| r.tab == tab);
        let old = self.views.borrow_mut().remove(&tab);
        if let Some(old) = old {
            self.dispose(old);
        }
        let gone = self.popups.drop_of(tab);
        self.let_go(gone);
        self.naps.borrow_mut().remove(&tab);
        if !private {
            self.erasures.cancel(&store);
        }

        // If the browser process previously exited, restart the shared WebView2 environment once.
        self.ensure_environment_running()?;

        let store_key = store.clone();
        let env_generation = self.env.borrow().current_generation();
        let surface = self.popups.new_surface();
        let view = View::new(ViewParams {
            tab: Some(tab),
            surface,
            private,
            store,
            env_generation,
            initial_url: url,
            is_restore,
            restore_scroll,
            popup_handoff: None,
            profile_dir: self.profile_dir.clone(),
            events: Rc::clone(&self.events),
            on_accel: Rc::clone(&self.on_accel),
            on_focus: Rc::clone(&self.on_focus),
            on_fullscreen: Rc::clone(&self.on_fullscreen),
            on_context_menu: Rc::clone(&self.on_context_menu),
            on_browser_exit: Rc::clone(&self.on_browser_exit),
            on_controller_failed: Rc::clone(&self.on_controller_failed),
            open_pending: Rc::clone(&self.open_pending),
            desk: Rc::downgrade(&self.desk),
            popups: Rc::downgrade(&self.popups),
            downloads: Rc::downgrade(&self.downloads),
            agent_diag: self.world.is_test(),
        })?;

        let ready_env = {
            let mut state = self.env.borrow_mut();
            match &mut *state {
                EnvState::Creating { waiting, .. } => {
                    waiting.push(Rc::downgrade(&view.inner));
                    None
                }
                EnvState::Ready { env, .. } => Some(env.clone()),
                EnvState::NeedsRestart { .. } => None,
                EnvState::Failed(msg) => return Err(WebError::new(msg.clone())),
            }
        };
        if let Some(environment) = ready_env {
            enum Claim {
                Adopt(ICoreWebView2Controller),
                WaitOnSpare,
                CreateFresh,
            }
            let claim = if !private && env_generation == 1 {
                let mut guard = self.spare.borrow_mut();
                match &mut *guard {
                    WarmSpare::Ready { store: s, .. } if *s == store_key => {
                        let old = std::mem::replace(&mut *guard, WarmSpare::Consumed);
                        match old {
                            WarmSpare::Ready { controller, .. } => Claim::Adopt(controller),
                            WarmSpare::Creating { .. } | WarmSpare::Consumed => Claim::CreateFresh,
                        }
                    }
                    WarmSpare::Creating { store: s, waiting }
                        if *s == store_key && waiting.is_none() =>
                    {
                        *waiting = Some(Rc::downgrade(&view.inner));
                        Claim::WaitOnSpare
                    }
                    WarmSpare::Consumed => Claim::CreateFresh,
                    WarmSpare::Ready { .. } | WarmSpare::Creating { .. } => {
                        drop(guard);
                        discard_warm_spare(&self.spare);
                        Claim::CreateFresh
                    }
                }
            } else {
                Claim::CreateFresh
            };
            match claim {
                Claim::Adopt(ctrl) => adopt_ready_controller(&view.inner, &environment, ctrl),
                Claim::WaitOnSpare => view.set_environment(&environment),
                Claim::CreateFresh => view.attach_environment(&environment),
            }
        }
        self.views.borrow_mut().insert(tab, view);
        Ok(surface)
    }

    fn adopt_view(&mut self, tab: TabId, surface: SurfaceId) -> Result<SurfaceId, WebError> {
        if self.popups.take_closed(surface) {
            return Err(WebError::closed_by_page("the page closed its own window"));
        }
        let Some(Gone { view, .. }) = self.popups.take(surface) else {
            return Err(WebError::new(format!(
                "no pending view for surface {}",
                surface.0
            )));
        };
        self.drain_retiring(|r| r.tab == tab);
        let old = self.views.borrow_mut().remove(&tab);
        if let Some(old) = old {
            self.dispose(old);
        }
        self.naps.borrow_mut().remove(&tab);
        let view_inner = Rc::clone(&view.inner);
        self.views.borrow_mut().insert(tab, view);
        // Replay buffered download events before the view's own held events (matches `emblem-web-wk`).
        self.downloads.adopted(surface, tab);
        // Replay buffered events after inserting `view` and dropping the `self.views` borrow.
        View { inner: view_inner }.adopt(tab);
        Ok(surface)
    }

    fn sleep_view(&mut self, tab: TabId) {
        self.drain_retiring(|r| r.tab == tab);
        let Some(view) = self.views.borrow_mut().remove(&tab) else {
            return;
        };
        self.next_nap_id = self.next_nap_id.saturating_add(1);
        let nap_id = self.next_nap_id;
        let url = view.last_url();
        let store = view.store();
        let nap = Nap {
            id: nap_id,
            url: url.clone(),
            private: view.private(),
            store: store.clone(),
            scroll: None,
        };
        self.naps.borrow_mut().insert(tab, nap);
        if self.downloads.live_on(view.surface()) > 0 {
            // Its downloads would stop with it: keep it hidden instead (no scroll is kept).
            self.dispose(view);
            return;
        }
        let Some(wv) = url.as_ref().and_then(|_| view.webview_for_scroll()) else {
            view.destroy();
            return;
        };
        view.begin_retiring();
        let ret_view = Rc::clone(&view.inner);
        self.retiring.borrow_mut().insert(
            nap_id,
            RetiringView {
                tab,
                store,
                started: Instant::now(),
                view,
            },
        );
        let naps_weak = Rc::downgrade(&self.naps);
        let ret_weak = Rc::downgrade(&self.retiring);
        scroll::read_isolated(&wv, move |pos| {
            if let Some(pos) = pos
                && let Some(naps_rc) = naps_weak.upgrade()
                && let Ok(mut naps) = naps_rc.try_borrow_mut()
                && let Some(entry) = naps.get_mut(&tab)
                && entry.id == nap_id
            {
                entry.scroll = Some(pos);
            }
            let view_handle = View { inner: ret_view };
            view_handle.schedule_retire_done(move || {
                if let Some(ret_rc) = ret_weak.upgrade() {
                    let done = ret_rc
                        .try_borrow_mut()
                        .ok()
                        .and_then(|mut map| map.remove(&nap_id));
                    if let Some(ret) = done {
                        ret.view.destroy();
                    }
                }
            });
        });
    }

    fn forget_view(&mut self, tab: TabId) {
        self.drain_retiring(|r| r.tab == tab);
        self.naps.borrow_mut().remove(&tab);
        let gone = self.popups.drop_of(tab);
        self.let_go(gone);
        let view = self.views.borrow_mut().remove(&tab);
        if let Some(view) = view {
            self.dispose(view);
        }
    }

    /// Pending views that will never be adopted: their downloads move to their opener
    /// (`Downloads::orphaned`), then each view goes (`dispose`).
    fn let_go(&mut self, gone: Vec<Gone>) {
        for Gone {
            surface,
            opener,
            view,
        } in gone
        {
            self.downloads.orphaned(surface, opener);
            self.dispose(view);
        }
    }

    /// A view that leaves its tab (or a pending view that goes): destroyed, unless it still owns
    /// a download, which WebView2 would stop. Then it is hidden and kept (`keepers`) until those
    /// end; past `keep::MAX_KEEPERS` its downloads are reported failed and it is destroyed.
    fn dispose(&mut self, view: View) {
        let surface = view.surface();
        match keep::keep_view(self.downloads.live_on(surface), self.keepers.len()) {
            KeepView::Destroy => view.destroy(),
            KeepView::Keep => {
                // Hides it, stops its events and answers its questions (a download still asking
                // is cancelled).
                view.begin_retiring();
                self.keepers.push(view);
            }
            KeepView::Full => {
                let failed = self.downloads.fail_all_of(surface);
                view.destroy();
                wv::report(&format!(
                    "{} views are already kept for their downloads: {failed} download(s) of a closed view stopped",
                    keep::MAX_KEEPERS
                ));
            }
        }
    }

    /// Destroys the kept views whose downloads have all ended (`keep::keeper_done`).
    fn sweep_keepers(&mut self) {
        if self.keepers.is_empty() {
            return;
        }
        let (done, kept): (Vec<View>, Vec<View>) = std::mem::take(&mut self.keepers)
            .into_iter()
            .partition(|v| keep::keeper_done(self.downloads.live_on(v.surface())));
        self.keepers = kept;
        for view in done {
            view.destroy();
        }
    }

    fn restore_view(&mut self, tab: TabId) -> Result<SurfaceId, WebError> {
        self.drain_retiring(|r| r.tab == tab);
        let Some(nap) = self.naps.borrow_mut().remove(&tab) else {
            return Err(WebError::new(format!("tab {} has no sleep state", tab.0)));
        };
        let has_url = nap.url.is_some();
        let scroll = has_url.then_some(nap.scroll).flatten();
        let surface =
            self.create_view_for(tab, nap.url, nap.private, nap.store, has_url, scroll)?;
        if !has_url {
            // A sleeping tab with no URL (blank or failed first load) starts no navigation; finish
            // immediately so `tab.wait` never hangs (matches `emblem-web-wk`).
            (self.events)(WebEvent::LoadFinished { tab });
        }
        Ok(surface)
    }

    fn run_on_view(&self, tab: TabId, op: PendingOp) -> Result<(), WebError> {
        let views = self.views.borrow();
        let view = views
            .get(&tab)
            .ok_or_else(|| WebError::new(format!("tab {} has no view", tab.0)))?;
        view.run_or_queue(op);
        Ok(())
    }
}

impl Drop for WvEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl WebEngine for WvEngine {
    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    fn pip_active(&self, tab: TabId) -> Option<bool> {
        self.views.borrow().get(&tab).map(View::pip_active)
    }

    fn seed_download_ids(&mut self, next: u64) {
        self.downloads.seed(next);
    }

    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
        let now = Instant::now();
        // Retry locked profile erasures, prune expired/closed pending popups, and clean up timed-out
        // retiring sleep views (zero timers).
        self.erasures.sweep();
        self.drain_retiring(|r| now.saturating_duration_since(r.started) >= RETIRE_TIMEOUT);
        let gone = self.popups.prune(now);
        self.let_go(gone);
        self.sweep_keepers();

        // Explicit arm for every Effect variant (no `_ =>` wildcard, per P7 plan).
        match e {
            Effect::CreateView {
                tab,
                url,
                private,
                share_store_with: _,
                store,
            } => self
                .create_view_for(*tab, url.clone(), *private, store.clone(), false, None)
                .map(Some),
            Effect::AdoptView { tab, surface } => self.adopt_view(*tab, *surface).map(Some),
            Effect::RejectView { surface } => {
                let _was_closed = self.popups.take_closed(*surface);
                if let Some(gone) = self.popups.take(*surface) {
                    self.let_go(vec![gone]);
                }
                Ok(None)
            }
            Effect::DestroyView { tab, snapshot } => {
                if *snapshot {
                    self.sleep_view(*tab);
                } else {
                    self.forget_view(*tab);
                }
                Ok(None)
            }
            Effect::RestoreView { tab } => self.restore_view(*tab).map(Some),
            Effect::Navigate { tab, url } => {
                self.run_on_view(*tab, PendingOp::Navigate(url.clone()))?;
                Ok(None)
            }
            Effect::Reload { tab } => {
                self.reload_view(*tab, false)?;
                Ok(None)
            }
            Effect::Back { tab } => {
                self.run_on_view(*tab, PendingOp::Back)?;
                Ok(None)
            }
            Effect::Forward { tab } => {
                self.run_on_view(*tab, PendingOp::Forward)?;
                Ok(None)
            }
            Effect::StopLoading { tab } => {
                if let Some(view) = self.views.borrow().get(tab) {
                    view.run_or_queue(PendingOp::Stop);
                }
                Ok(None)
            }
            Effect::AnswerDialog { id, answer } => {
                if matches!(answer, emblem_domain::DialogAnswer::Credentials { .. })
                    && let Some(surface) = self.desk.basic_auth_surface(*id)
                    && let Some(view) = self
                        .views
                        .borrow()
                        .values()
                        .find(|v| v.surface() == surface)
                {
                    view.mark_auth_retrying();
                }
                let captures = matches!(answer, emblem_domain::DialogAnswer::Accept)
                    .then(|| self.desk.permission_surface(*id))
                    .flatten();
                self.desk.answer(*id, answer);
                if let Some(surface) = captures {
                    let views = self.views.borrow();
                    let view = views.values().find(|v| v.surface() == surface);
                    let inner = view.map(|v| Rc::clone(&v.inner));
                    drop(views);
                    if let Some(inner) = inner {
                        view::may_capture(&inner);
                    }
                }
                Ok(None)
            }
            Effect::GestureForTest { tab } => {
                if !self.world.is_test() {
                    return Err(WebError::new(
                        "simulating a gesture is for test worlds only",
                    ));
                }
                let views = self.views.borrow();
                let view = views
                    .get(tab)
                    .ok_or_else(|| WebError::new(format!("tab {} has no view", tab.0)))?;
                view.mark_gesture(Instant::now());
                Ok(None)
            }
            Effect::Eval {
                tab,
                script,
                reply,
                max_units,
            } => {
                self.run_on_view(
                    *tab,
                    PendingOp::Eval {
                        script: script.clone(),
                        reply: *reply,
                        max_units: *max_units,
                    },
                )?;
                Ok(None)
            }
            Effect::AgentSnapshot {
                tab,
                mode,
                ref_id,
                frame,
                max_chars,
                reply,
                max_units,
            } => {
                self.run_on_view(
                    *tab,
                    PendingOp::AgentSnapshot(agent::SnapshotRequest {
                        mode: *mode,
                        ref_id: ref_id.clone(),
                        frame: frame.clone(),
                        max_chars: *max_chars,
                        reply: *reply,
                        max_units: *max_units,
                    }),
                )?;
                Ok(None)
            }
            Effect::AgentAct {
                tab,
                ref_id,
                action,
                value,
                keys,
                checked,
                max_chars,
                reply,
                max_units,
            } => {
                self.run_on_view(
                    *tab,
                    PendingOp::AgentAct(agent::ActRequest {
                        ref_id: ref_id.clone(),
                        action: *action,
                        value: value.clone(),
                        keys: keys.clone(),
                        checked: *checked,
                        max_chars: *max_chars,
                        reply: *reply,
                        max_units: *max_units,
                    }),
                )?;
                Ok(None)
            }
            Effect::AgentCancel { tab, reply } => {
                self.run_on_view(*tab, PendingOp::AgentCancel(*reply))?;
                Ok(None)
            }
            Effect::AgentElementFacts {
                tab,
                refs,
                reply,
                max_units,
            } => {
                self.run_on_view(
                    *tab,
                    PendingOp::AgentFacts(agent::FactsRequest {
                        refs: refs.clone(),
                        reply: *reply,
                        max_units: *max_units,
                    }),
                )?;
                Ok(None)
            }
            Effect::AgentFillForm {
                tab,
                fields,
                max_chars,
                reply,
                max_units,
            } => {
                self.run_on_view(
                    *tab,
                    PendingOp::AgentFillForm(agent::FillFormRequest {
                        fields: fields.clone(),
                        max_chars: *max_chars,
                        reply: *reply,
                        max_units: *max_units,
                    }),
                )?;
                Ok(None)
            }
            Effect::AgentWaitFor {
                tab,
                condition,
                value,
                timeout_ms,
                reply,
                max_units,
            } => {
                self.run_on_view(
                    *tab,
                    PendingOp::AgentWaitFor(agent::WaitForRequest {
                        condition: *condition,
                        value: value.clone(),
                        timeout_ms: *timeout_ms,
                        reply: *reply,
                        max_units: *max_units,
                    }),
                )?;
                Ok(None)
            }
            Effect::AgentFindRefs {
                tab,
                query,
                max_results,
                reply,
                max_units,
            } => {
                self.run_on_view(
                    *tab,
                    PendingOp::AgentFindRefs(agent::FindRefsRequest {
                        query: query.clone(),
                        max_results: *max_results,
                        reply: *reply,
                        max_units: *max_units,
                    }),
                )?;
                Ok(None)
            }
            Effect::AgentScreenshot {
                tab,
                name,
                marks,
                ref_id,
                reply,
            } => {
                self.run_on_view(
                    *tab,
                    PendingOp::AgentScreenshot(agent::AgentScreenshotRequest {
                        name: name.clone(),
                        marks: *marks,
                        ref_id: ref_id.clone(),
                        reply: *reply,
                    }),
                )?;
                Ok(None)
            }
            Effect::AgentNetworkBody {
                tab,
                request_id,
                body,
                max_bytes,
                reply,
            } => {
                if !self.world.is_test() {
                    (self.events)(WebEvent::EvalResult {
                        reply: *reply,
                        value: Err("network bodies are allowed only in test worlds".to_owned()),
                    });
                    return Ok(None);
                }
                self.run_on_view(
                    *tab,
                    PendingOp::AgentNetworkBody {
                        request_id: request_id.clone(),
                        body: *body,
                        max_bytes: *max_bytes,
                        reply: *reply,
                    },
                )?;
                Ok(None)
            }
            Effect::AgentPageShim { reply, .. } => {
                (self.events)(WebEvent::EvalResult {
                    reply: *reply,
                    value: Ok(serde_json::json!({
                        "enabled": false,
                        "active": false,
                        "tampered": false,
                        "tampered_apis": [],
                        "console": [],
                        "network": []
                    })
                    .to_string()),
                });
                Ok(None)
            }
            Effect::AgentStorage {
                tab,
                kind,
                key,
                script,
                reply,
                ..
            } => {
                if !self.world.is_test() {
                    (self.events)(WebEvent::EvalResult {
                        reply: *reply,
                        value: Err("agent.storage is allowed only in test worlds".to_owned()),
                    });
                    return Ok(None);
                }
                self.run_on_view(
                    *tab,
                    PendingOp::AgentStorage {
                        kind: *kind,
                        key: key.clone(),
                        script: script.clone(),
                        reply: *reply,
                    },
                )?;
                Ok(None)
            }
            Effect::Screenshot { tab, name, reply } => {
                self.run_on_view(
                    *tab,
                    PendingOp::Screenshot {
                        name: name.clone(),
                        reply: *reply,
                    },
                )?;
                Ok(None)
            }
            Effect::SetPageZoom { tab, permille } => {
                if let Some(view) = self.views.borrow().get(tab) {
                    view.run_or_queue(PendingOp::SetZoom(*permille));
                }
                Ok(None)
            }
            Effect::SetMuted { tab, muted } => {
                // A tab with no view: its next one is muted when it is made.
                if let Some(view) = self.views.borrow().get(tab) {
                    view.run_or_queue(PendingOp::SetMuted(*muted));
                }
                Ok(None)
            }
            Effect::Find {
                tab,
                query,
                case,
                word,
                step,
                reply,
            } => {
                self.run_on_view(
                    *tab,
                    PendingOp::Find {
                        query: query.clone(),
                        case: *case,
                        word: *word,
                        step: *step,
                        reply: *reply,
                    },
                )?;
                Ok(None)
            }
            Effect::FindEnd { tab } => {
                if let Some(view) = self.views.borrow().get(tab) {
                    view.run_or_queue(PendingOp::FindEnd);
                }
                Ok(None)
            }
            Effect::KillContentForTest { tab } => {
                if !self.world.is_test() {
                    return Err(WebError::new("killing a page is for test worlds only"));
                }
                self.run_on_view(*tab, PendingOp::KillContent)?;
                Ok(None)
            }
            Effect::EraseStore { key } => {
                if matches!(key, StoreKey::World) {
                    return Err(WebError::new("the world's own data store is never erased"));
                }
                discard_warm_spare_if_store(&self.spare, key);
                self.drain_retiring(|r| &r.store == key);
                let _cancelled = self.downloads.cancel_for_store(key);
                self.naps.borrow_mut().retain(|_, nap| &nap.store != key);
                for view in self.views.borrow().values() {
                    if !view.private() && &view.store() == key {
                        view.request_profile_erase();
                    }
                }
                self.erasures.erase(key)?;
                Ok(None)
            }
            Effect::WatchDownloads { on } => {
                self.downloads.watch(*on);
                Ok(None)
            }
            Effect::StartDownload { tab, url } => {
                if !self.world.is_test() {
                    return Err(WebError::new("a test download is for test worlds only"));
                }
                self.run_on_view(*tab, PendingOp::StartDownload(url.clone()))?;
                Ok(None)
            }
            Effect::PauseDownload { id } => {
                self.downloads.pause(*id);
                Ok(None)
            }
            Effect::ResumeDownload { id } => {
                self.downloads.resume(*id);
                Ok(None)
            }
            Effect::CancelDownload { id } => {
                self.downloads.cancel(*id);
                Ok(None)
            }
            Effect::AskToKeep { id, tab } => {
                let (id, downloads) = (*id, Rc::downgrade(&self.downloads));
                let failed = Box::new(move || {
                    if let Some(downloads) = downloads.upgrade() {
                        downloads.cannot_ask(id);
                    }
                });
                match self.views.borrow().get(tab) {
                    Some(view) => view.ask_to_keep(failed),
                    None => failed(),
                }
                Ok(None)
            }

            // App-owned effects (same contract as `emblem-web-wk`: web engine answers `Ok(None)`).
            Effect::FocusField
            | Effect::Timer { .. }
            | Effect::ResizeWindowForTest { .. }
            | Effect::FetchIcon { .. }
            | Effect::UpdateFetchFeed { .. }
            | Effect::UpdateStage { .. }
            | Effect::OpenExternal { .. }
            | Effect::RevealInFinder { .. }
            | Effect::CopyText { .. }
            | Effect::SwitchProfile { .. }
            | Effect::DeleteProfile { .. }
            | Effect::ChooseSavePath { .. }
            | Effect::Share { .. }
            | Effect::OpenWindow { .. }
            | Effect::CloseWindow { .. }
            | Effect::FocusWindow { .. }
            | Effect::AskAgentSession { .. }
            | Effect::AskAgentOrigin { .. }
            | Effect::AskAgentConfirm { .. }
            | Effect::ProveAgentConfirm { .. }
            | Effect::VaultLoadIndex
            | Effect::VaultFill { .. }
            | Effect::VaultCompare { .. }
            | Effect::VaultSave { .. }
            | Effect::VaultDropHold { .. }
            | Effect::VaultDropPad { .. }
            | Effect::VaultReveal { .. }
            | Effect::VaultCopyPassword { .. }
            | Effect::VaultEdit { .. }
            | Effect::VaultDelete { .. }
            | Effect::VaultImport { .. }
            | Effect::VaultTrashFile => Ok(None),

            // Startup / cleanup no-ops until W3–W5 implement them cleanly.
            Effect::InstallRules { .. }
            | Effect::RemoveRules
            | Effect::SetHidden { .. }
            | Effect::EndPick { .. }
            | Effect::InspectorOff
            | Effect::PauseMedia { .. }
            | Effect::StopCapture { .. }
            | Effect::VaultCheckSignIn { .. }
            | Effect::SetFormsEnabled { .. } => Ok(None),

            // Explicitly unsupported until W3 / W4 (never a wildcard, never a panic).
            Effect::CreateReaderView { .. } => {
                Err(WebError::new("unsupported on Windows: CreateReaderView"))
            }
            Effect::StartPick { .. } => Err(WebError::new("unsupported on Windows: StartPick")),
            Effect::ClearData { .. } => Err(WebError::new("unsupported on Windows: ClearData")),
            Effect::AskLiveWork { tab, ask } => {
                self.run_on_view(*tab, PendingOp::AskLiveWork { ask: *ask })?;
                Ok(None)
            }
            Effect::PictureInPicture {
                tab,
                only_start,
                reply,
            } => {
                self.run_on_view(
                    *tab,
                    PendingOp::PictureInPicture {
                        only_start: *only_start,
                        reply: *reply,
                    },
                )?;
                Ok(None)
            }
            Effect::Print { tab } => {
                let views = self.views.borrow();
                let view = views
                    .get(tab)
                    .ok_or_else(|| WebError::new(format!("tab {} has no view", tab.0)))?;
                view.print_page()?;
                Ok(None)
            }
            Effect::SavePage { .. } => Err(WebError::new("unsupported on Windows: SavePage")),
            Effect::Inspect { .. } => Err(WebError::new("unsupported on Windows: Inspect")),
            Effect::ReloadFromOrigin { tab } => {
                self.reload_view(*tab, true)?;
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod real_profile_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_match_actual_webview2_support_and_test_world_gate() {
        let real = capabilities_for(&World::Real);
        assert!(!real.user_scripts_at_start);
        assert!(!real.kill_for_test);
        assert!(real.pip);
        assert!(!real.content_rules);
        assert!(!real.clear_data);
        assert!(!real.inspector);
        assert!(!real.sign_in_forms);
        assert!(real.agent_snapshot);
        assert!(real.agent_frames);
        assert!(real.agent_trusted_input);
        assert!(real.agent_js_input);
        assert!(!real.agent_screenshot_marks);
        assert!(!real.agent_network_bodies);
        assert!(!real.agent_console_native);

        let test_world = World::parse("b6test").unwrap();
        let test_caps = capabilities_for(&test_world);
        assert!(test_caps.kill_for_test);
        assert!(!test_caps.user_scripts_at_start);
        assert!(test_caps.agent_snapshot);
        assert!(test_caps.agent_frames);
        assert!(test_caps.agent_trusted_input);
        assert!(test_caps.agent_js_input);
        assert!(test_caps.agent_screenshot_marks);
        assert!(test_caps.agent_network_bodies);
        assert!(test_caps.agent_console_native);
    }
}
