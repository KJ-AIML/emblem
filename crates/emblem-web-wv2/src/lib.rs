#![cfg(windows)]
//! `emblem-web-wv2` (L5): the Windows web engine (`WebEngine`) over Microsoft Edge WebView2
//! (`webview2-com`, ADR-007).
//!
//! Layer rules: ADR-001 "Crate tree", ADR-007; checked by `cargo xtask verify` (`layers`, `unsafe`).
//! L5 crates never depend on each other; `emblem-web-wv2` shares only `windows::Win32::Foundation::HWND`
//! with `emblem-sys-win` through `apps/emblem`.

pub mod env;
pub mod snapshot;
mod view;
pub mod wv;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use emblem_domain::vault::Site;
use emblem_engine::{Capabilities, Effect, WebEngine, WebError, WebEvent};
use emblem_primitives::{DownloadId, HoldId, Secret, SiteUrl, SurfaceId, TabId, Username, World};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment;
use windows::Win32::Foundation::HWND;

use crate::view::{PendingOp, View, ViewInner, ViewParams, attach_controller};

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

enum EnvState {
    Creating {
        waiting: Vec<Weak<RefCell<ViewInner>>>,
    },
    Ready(ICoreWebView2Environment),
    Failed(String),
}

/// The Windows web engine (`WebEngine` over WebView2).
pub struct WvEngine {
    _world: World,
    profile_dir: PathBuf,
    downloads: DownloadSetup,
    events: Events,
    env: Rc<RefCell<EnvState>>,
    views: BTreeMap<TabId, View>,
    sleep_urls: BTreeMap<TabId, SiteUrl>,
    next_surface: u64,
    on_accel: AcceleratorSlot,
    on_focus: FocusSlot,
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

        let env_state = Rc::new(RefCell::new(EnvState::Creating {
            waiting: Vec::new(),
        }));
        let env_for_cb = Rc::clone(&env_state);
        env::create_environment(&profile_dir, move |result| {
            let waiting = {
                let mut state = env_for_cb.borrow_mut();
                let waiting = match &mut *state {
                    EnvState::Creating { waiting } => std::mem::take(waiting),
                    _ => Vec::new(),
                };
                match result {
                    Ok(environment) => {
                        *state = EnvState::Ready(environment);
                    }
                    Err(msg) => {
                        wv::report(&msg);
                        *state = EnvState::Failed(msg);
                    }
                }
                waiting
            };
            let ready_env = match &*env_for_cb.borrow() {
                EnvState::Ready(e) => Some(e.clone()),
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
        .map_err(WebError::new)?;

        // Full struct literal (never `..Default::default()`, per P7 plan): any capability added on
        // the Mac line fails to compile here until explicitly decided.
        let caps = Capabilities {
            content_rules: false,
            user_scripts_at_start: true,
            isolated_world: false,
            session_state: false,
            kill_for_test: false,
            host_style_sheets: false,
            pip: false,
            inspector: false,
            sign_in_forms: false,
            passkeys: false,
        };

        Ok(WvEngine {
            _world: world.clone(),
            profile_dir,
            downloads,
            events: Rc::from(events),
            env: env_state,
            views: BTreeMap::new(),
            sleep_urls: BTreeMap::new(),
            next_surface: 1,
            on_accel: Rc::default(),
            on_focus: Rc::default(),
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

    /// Password forms flag hook (no-op in W1; `Capabilities::sign_in_forms == false` until W5).
    pub fn set_forms_enabled(&mut self, _on: bool) {}

    /// Vault hold hooks (no-ops in W1 while `sign_in_forms == false`; real W5 implementation follows).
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

    fn create_view_for(
        &mut self,
        tab: TabId,
        url: Option<SiteUrl>,
        private: bool,
        store: emblem_primitives::StoreKey,
    ) -> Result<SurfaceId, WebError> {
        if let Some(old) = self.views.remove(&tab) {
            old.destroy();
        }
        self.sleep_urls.remove(&tab);
        let surface = self.alloc_surface();
        let view = View::new(ViewParams {
            tab,
            surface,
            private,
            store,
            initial_url: url,
            profile_dir: self.profile_dir.clone(),
            events: Rc::clone(&self.events),
            on_accel: Rc::clone(&self.on_accel),
            on_focus: Rc::clone(&self.on_focus),
        })?;

        let ready_env = {
            let mut state = self.env.borrow_mut();
            match &mut *state {
                EnvState::Creating { waiting } => {
                    waiting.push(Rc::downgrade(&view.inner));
                    None
                }
                EnvState::Ready(environment) => Some(environment.clone()),
                EnvState::Failed(msg) => return Err(WebError::new(msg.clone())),
            }
        };
        if let Some(environment) = ready_env {
            view.attach_environment(&environment);
        }
        self.views.insert(tab, view);
        Ok(surface)
    }

    fn view(&self, tab: TabId) -> Result<&View, WebError> {
        self.views
            .get(&tab)
            .ok_or_else(|| WebError::new(format!("tab {} has no view", tab.0)))
    }
}

impl Drop for WvEngine {
    fn drop(&mut self) {
        let views = std::mem::take(&mut self.views);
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
            Effect::DestroyView { tab, snapshot: _ } => {
                if let Some(view) = self.views.remove(tab) {
                    if let Some(url) = view.last_url() {
                        self.sleep_urls.insert(*tab, url);
                    }
                    view.destroy();
                }
                Ok(None)
            }
            Effect::RestoreView { tab } => {
                let url = self.sleep_urls.remove(tab);
                self.create_view_for(*tab, url, false, emblem_primitives::StoreKey::World)
                    .map(Some)
            }
            Effect::Navigate { tab, url } => {
                self.view(*tab)?
                    .run_or_queue(PendingOp::Navigate(url.clone()));
                Ok(None)
            }
            Effect::Reload { tab } => {
                self.view(*tab)?.run_or_queue(PendingOp::Reload);
                Ok(None)
            }
            Effect::Back { tab } => {
                self.view(*tab)?.run_or_queue(PendingOp::Back);
                Ok(None)
            }
            Effect::Forward { tab } => {
                self.view(*tab)?.run_or_queue(PendingOp::Forward);
                Ok(None)
            }
            Effect::StopLoading { tab } => {
                if let Some(view) = self.views.get(tab) {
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
                self.view(*tab)?.run_or_queue(PendingOp::Eval {
                    script: script.clone(),
                    reply: *reply,
                    max_units: *max_units,
                });
                Ok(None)
            }
            Effect::Screenshot { tab, name, reply } => {
                self.view(*tab)?.run_or_queue(PendingOp::Screenshot {
                    name: name.clone(),
                    reply: *reply,
                });
                Ok(None)
            }
            Effect::SetPageZoom { tab, permille } => {
                if let Some(view) = self.views.get(tab) {
                    view.run_or_queue(PendingOp::SetZoom(*permille));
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

            // Startup / cleanup no-ops until W2–W5 implement them cleanly.
            Effect::InstallRules { .. }
            | Effect::RemoveRules
            | Effect::SetHidden { .. }
            | Effect::EndPick { .. }
            | Effect::FindEnd { .. }
            | Effect::InspectorOff
            | Effect::WatchDownloads { .. }
            | Effect::EraseStore { .. }
            | Effect::PauseMedia { .. }
            | Effect::VaultCheckSignIn { .. }
            | Effect::SetFormsEnabled { .. } => Ok(None),

            // Explicitly unsupported in W1 (never a wildcard, never a panic).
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
            Effect::KillContentForTest { .. } => {
                Err(WebError::new("unsupported on Windows: KillContentForTest"))
            }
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
