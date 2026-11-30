#![cfg(windows)]
//! `emblem-web-wv2` (L5): the Windows web engine (`WebEngine`) over Microsoft Edge WebView2
//! (`webview2-com`, ADR-007).
//!
//! Layer rules: ADR-001 "Crate tree", ADR-007; checked by `cargo xtask verify` (`layers`, `unsafe`).
//! L5 crates never depend on each other; `emblem-web-wv2` shares only `windows::Win32::Foundation::HWND`
//! with `emblem-sys-win` through `apps/emblem`.

pub mod env;
pub mod erase;
pub mod nav;
pub mod snapshot;
mod view;
pub mod wv;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use emblem_domain::vault::Site;
use emblem_engine::{Capabilities, Effect, WebEngine, WebError, WebEvent};
use emblem_primitives::{
    DownloadId, HoldId, Secret, SiteUrl, StoreKey, SurfaceId, TabId, Username, World,
};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment;
use windows::Win32::Foundation::HWND;

use crate::erase::Erasures;
use crate::view::{BrowserExitCallback, PendingOp, View, ViewInner, ViewParams, attach_controller};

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

/// Download setup handed in at launch (mirrors `emblem_web_wk::DownloadSetup`).
#[derive(Debug, Clone)]
pub struct DownloadSetup {
    pub dir: PathBuf,
    pub first_id: DownloadId,
}

/// Saved state of a sleeping tab (`DestroyView { snapshot: true }`) kept in memory until
/// `RestoreView` wakes it (or `DestroyView { snapshot: false }` / `EraseStore` forgets it).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Nap {
    url: Option<SiteUrl>,
    private: bool,
    store: StoreKey,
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
    /// Browser process exited; the next `CreateView` recreates the environment once.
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

/// The Windows web engine (`WebEngine` over WebView2).
pub struct WvEngine {
    world: World,
    profile_dir: PathBuf,
    downloads: DownloadSetup,
    events: Events,
    env: Rc<RefCell<EnvState>>,
    views: Rc<RefCell<BTreeMap<TabId, View>>>,
    naps: BTreeMap<TabId, Nap>,
    erasures: Erasures,
    next_surface: u64,
    on_accel: AcceleratorSlot,
    on_focus: FocusSlot,
    on_browser_exit: BrowserExitCallback,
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
        if env::runtime_version().is_none() {
            return Err(WebError::new(
                "Microsoft Edge WebView2 Runtime is not installed",
            ));
        }

        // Sweep any profile folders left queued for deletion before WebView2 opens its user-data
        // folder (Plan Decision 9).
        let erasures = Erasures::sweep_at_start(profile_dir.clone());

        let events: Events = Rc::from(events);
        let views: Rc<RefCell<BTreeMap<TabId, View>>> = Rc::new(RefCell::new(BTreeMap::new()));
        let env_state = Rc::new(RefCell::new(EnvState::Creating {
            generation: 1,
            waiting: Vec::new(),
        }));
        start_environment(&profile_dir, &env_state, 1)?;

        let env_for_exit = Rc::clone(&env_state);
        let views_for_exit = Rc::clone(&views);
        let events_for_exit = Rc::clone(&events);
        let on_browser_exit: BrowserExitCallback = Rc::new(move |failed_gen: u64| {
            let transitioned = {
                let mut state = env_for_exit.borrow_mut();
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
            let crashed_tabs: Vec<TabId> = views_for_exit
                .borrow()
                .iter()
                .filter_map(|(&tab, view)| {
                    (view.env_generation() == failed_gen && view.mark_crashed()).then_some(tab)
                })
                .collect();
            for tab in crashed_tabs {
                events_for_exit(WebEvent::ContentCrashed { tab });
            }
        });

        // Full struct literal (never `..Default::default()`, per P7 plan): any capability added on
        // the Mac line fails to compile here until explicitly decided.
        let caps = Capabilities {
            content_rules: false,
            user_scripts_at_start: true,
            isolated_world: false,
            session_state: false,
            kill_for_test: true,
            host_style_sheets: false,
            pip: false,
            inspector: false,
            sign_in_forms: false,
            passkeys: false,
        };

        Ok(WvEngine {
            world: world.clone(),
            profile_dir,
            downloads,
            events,
            env: env_state,
            views,
            naps: BTreeMap::new(),
            erasures,
            next_surface: 1,
            on_accel: Rc::default(),
            on_focus: Rc::default(),
            on_browser_exit,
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

    /// The container `HWND` of `surface`, for `HostView::place` (`None` once destroyed).
    pub fn native_view(&self, surface: SurfaceId) -> Option<HWND> {
        self.views
            .borrow()
            .values()
            .find(|v| v.surface() == surface)
            .map(View::hwnd)
    }

    /// The world's profile folder.
    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    /// The world's downloads folder (R9).
    pub fn downloads_dir(&self) -> &Path {
        &self.downloads.dir
    }

    /// Password forms flag hook (no-op until W5; `Capabilities::sign_in_forms == false`).
    pub fn set_forms_enabled(&mut self, _on: bool) {}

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

    fn alloc_surface(&mut self) -> SurfaceId {
        let id = SurfaceId(self.next_surface);
        self.next_surface = self.next_surface.saturating_add(1);
        id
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

    fn reload_view(&mut self, tab: TabId) -> Result<(), WebError> {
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
            return self.run_on_view(tab, PendingOp::Reload);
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

    fn create_view_for(
        &mut self,
        tab: TabId,
        url: Option<SiteUrl>,
        private: bool,
        store: StoreKey,
    ) -> Result<SurfaceId, WebError> {
        if let Some(old) = self.views.borrow_mut().remove(&tab) {
            old.destroy();
        }
        self.naps.remove(&tab);
        if !private {
            self.erasures.cancel(&store);
        }

        // If the browser process previously exited, restart the shared WebView2 environment once.
        self.ensure_environment_running()?;

        let env_generation = self.env.borrow().current_generation();
        let surface = self.alloc_surface();
        let view = View::new(ViewParams {
            tab,
            surface,
            private,
            store,
            env_generation,
            initial_url: url,
            profile_dir: self.profile_dir.clone(),
            events: Rc::clone(&self.events),
            on_accel: Rc::clone(&self.on_accel),
            on_focus: Rc::clone(&self.on_focus),
            on_browser_exit: Rc::clone(&self.on_browser_exit),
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
            view.attach_environment(&environment);
        }
        self.views.borrow_mut().insert(tab, view);
        Ok(surface)
    }

    fn sleep_view(&mut self, tab: TabId) {
        if let Some(view) = self.views.borrow_mut().remove(&tab) {
            let nap = Nap {
                url: view.last_url(),
                private: view.private(),
                store: view.store(),
            };
            self.naps.insert(tab, nap);
            view.destroy();
        }
    }

    fn forget_view(&mut self, tab: TabId) {
        self.naps.remove(&tab);
        if let Some(view) = self.views.borrow_mut().remove(&tab) {
            view.destroy();
        }
    }

    fn restore_view(&mut self, tab: TabId) -> Result<SurfaceId, WebError> {
        let Some(nap) = self.naps.remove(&tab) else {
            return Err(WebError::new(format!("tab {} has no sleep state", tab.0)));
        };
        let has_url = nap.url.is_some();
        let surface = self.create_view_for(tab, nap.url, nap.private, nap.store)?;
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
        let views = std::mem::take(&mut *self.views.borrow_mut());
        for view in views.into_values() {
            view.destroy();
        }
    }
}

impl WebEngine for WvEngine {
    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
        // Retry any profile erasures that were previously blocked by an open handle.
        self.erasures.sweep();

        // Explicit arm for every Effect variant (no `_ =>` wildcard, per P7 plan).
        match e {
            Effect::CreateView {
                tab,
                url,
                private,
                share_store_with: _,
                store,
            } => self
                .create_view_for(*tab, url.clone(), *private, store.clone())
                .map(Some),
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
                self.reload_view(*tab)?;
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
                self.naps.retain(|_, nap| &nap.store != key);
                for view in self.views.borrow().values() {
                    if !view.private() && &view.store() == key {
                        view.request_profile_erase();
                    }
                }
                self.erasures.erase(key)?;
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
            | Effect::FindEnd { .. }
            | Effect::InspectorOff
            | Effect::WatchDownloads { .. }
            | Effect::PauseMedia { .. }
            | Effect::VaultCheckSignIn { .. }
            | Effect::SetFormsEnabled { .. } => Ok(None),

            // Explicitly unsupported until W2-B / W3 / W4 (never a wildcard, never a panic).
            Effect::CreateReaderView { .. } => {
                Err(WebError::new("unsupported on Windows: CreateReaderView"))
            }
            Effect::AdoptView { .. } => Err(WebError::new("unsupported on Windows: AdoptView")),
            Effect::RejectView { .. } => Err(WebError::new("unsupported on Windows: RejectView")),
            Effect::AnswerDialog { .. } => {
                Err(WebError::new("unsupported on Windows: AnswerDialog"))
            }
            Effect::GestureForTest { .. } => {
                Err(WebError::new("unsupported on Windows: GestureForTest"))
            }
            Effect::Find { .. } => Err(WebError::new("unsupported on Windows: Find")),
            Effect::StartDownload { .. } => {
                Err(WebError::new("unsupported on Windows: StartDownload"))
            }
            Effect::PauseDownload { .. } => {
                Err(WebError::new("unsupported on Windows: PauseDownload"))
            }
            Effect::ResumeDownload { .. } => {
                Err(WebError::new("unsupported on Windows: ResumeDownload"))
            }
            Effect::CancelDownload { .. } => {
                Err(WebError::new("unsupported on Windows: CancelDownload"))
            }
            Effect::StartPick { .. } => Err(WebError::new("unsupported on Windows: StartPick")),
            Effect::PictureInPicture { .. } => {
                Err(WebError::new("unsupported on Windows: PictureInPicture"))
            }
            Effect::Print { .. } => Err(WebError::new("unsupported on Windows: Print")),
            Effect::SavePage { .. } => Err(WebError::new("unsupported on Windows: SavePage")),
            Effect::Inspect { .. } => Err(WebError::new("unsupported on Windows: Inspect")),
            Effect::ReloadFromOrigin { .. } => {
                Err(WebError::new("unsupported on Windows: ReloadFromOrigin"))
            }
        }
    }
}
