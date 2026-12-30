//! `FakeWeb`: a `WebEngine` that keeps a record of what it was asked and makes no web views.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use emblem_domain::vault::{FieldKind, PageRect, Site};
use emblem_domain::{DialogAnswer, ExternalUrl};
use emblem_engine::{Capabilities, Effect, InspectPanel, SaveKind, WebEngine, WebError, WebEvent};
use emblem_primitives::{DialogId, HoldId, Secret, SiteUrl, StoreKey, SurfaceId, TabId, Username};

/// A web engine for tests. `apply` pushes every effect onto `applied` (in the order received,
/// including one it then fails) and answers the way a real engine does: `CreateView`,
/// `CreateReaderView` and `RestoreView` give back a new `SurfaceId`, every other effect `None`.
///
/// The fields are public: a test reads them, and sets `caps`, `next_surface` or `fail_next`
/// before the call it wants to shape.
///
/// It also keeps the set of tabs that hold a live view (`live()`), as a real engine would: a
/// `CreateView` or `RestoreView` that succeeds adds the tab, a `DestroyView` removes it. A test
/// compares it with the tabs the state says have a view (R1), and `overwritten` with nothing: a
/// view made for a tab that already had one is a view the state lost track of.
///
/// **Data stores** (P5): it keeps the `StoreKey` each tab's view was made with (`stores`: a
/// `CreateView` that is not private; a private tab and a reader view have none), the key a sleeping
/// tab will wake on (`naps`: `DestroyView {snapshot: true}` moves it there, `RestoreView` moves it
/// back, a forgotten or replaced tab loses it), and the `EraseStore` effects it was given
/// (`erased`). The real engine refuses to erase `StoreKey::World`; so does this one. An erase of a
/// key a live view still uses is noted in `erased_in_use`: the engine sends `DestroyView` for
/// every tab of a store first.
///
/// **Pending views** (a page that opened a window, `WebEvent::Opened`): a test that sends an
/// `Opened` with a surface first registers it (`open_pending`), as the real engine makes it
/// before it sends the event. A pending surface is in no tab, so it is not in `live`;
/// `AdoptView` moves it to its tab, `RejectView` drops it, and a test checks that `pending` is
/// empty after every step: each one was answered.
#[derive(Debug)]
pub struct FakeWeb {
    /// Every effect received, in order.
    pub applied: Vec<Effect>,
    /// The tabs of the `CreateView` effects that succeeded, in order.
    pub created: Vec<TabId>,
    /// The tabs of the `CreateReaderView` effects that succeeded, in order (a reader tab's view is
    /// made from its kept page, so it is never in `created` or `restored`).
    pub reader_views: Vec<TabId>,
    /// The tabs of the `RestoreView` effects that succeeded, in order.
    pub restored: Vec<TabId>,
    /// The tabs of the `DestroyView` effects that succeeded, in order.
    pub destroyed: Vec<TabId>,
    /// How many `InstallRules` effects succeeded.
    pub rules_installed: u32,
    /// How many `RemoveRules` effects succeeded.
    pub rules_removed: u32,
    /// What `capabilities()` reports. All `false` until a test sets them.
    pub caps: Capabilities,
    /// The id of the next surface `apply` makes; it moves on by one each time.
    pub next_surface: u64,
    /// When `Some`, the next `apply` returns this error instead of working (and clears it), so
    /// a test fails exactly one effect.
    pub fail_next: Option<WebError>,
    /// When true, the next `apply` panics (and clears this), so a test shows that the engine
    /// survives a web engine that crashes. The effect is recorded in `applied` first, as with
    /// `fail_next`.
    pub panic_next: bool,
    /// When `Some`, every effect it says `true` for is refused (recorded in `applied` first),
    /// until a test sets it back to `None`: a web engine that keeps saying no to one kind of
    /// effect.
    pub refuse: Option<fn(&Effect) -> bool>,
    /// The tabs that hold a live view now (see `live()`).
    pub live: BTreeSet<TabId>,
    /// The tabs a `CreateView` or `RestoreView` was made for while they still held a live view,
    /// in order. Empty in a browser whose state tells the truth about its views.
    pub overwritten: Vec<TabId>,
    /// The pending views (`open_pending`) not yet adopted or rejected.
    pub pending: BTreeSet<SurfaceId>,
    /// Pending views their own page closed (`close_pending_by_page`) that the engine has not
    /// answered yet: an `AdoptView` of one is refused with `WebError::closed_by_page`.
    pub closed_by_page: BTreeSet<SurfaceId>,
    /// The `AdoptView` effects that succeeded: (tab, surface), in order.
    pub adopted: Vec<(TabId, SurfaceId)>,
    /// The surfaces of the `RejectView` effects, in order (also one that was not pending).
    pub rejected: Vec<SurfaceId>,
    /// The `OpenExternal` effects, in order: the URL, and whether the person confirmed it.
    pub externals: Vec<(ExternalUrl, bool)>,
    /// The page dialogs the web engine holds a completion handler for (`raise_dialog`), by id,
    /// with their tab: not answered yet.
    pub dialogs_open: BTreeMap<DialogId, TabId>,
    /// Every answer a held dialog got, in order (`AnswerDialog`, or a cancel when its tab's view
    /// went, its page committed or crashed: what the real engine does). Each id at most once.
    pub dialog_answers: Vec<(DialogId, DialogAnswer)>,
    /// `AnswerDialog` effects for an id that was not held (answered already, or never raised):
    /// harmless, as in the real engine.
    pub stale_answers: Vec<DialogId>,
    /// The tabs of the `GestureForTest` effects, in order.
    pub gestures: Vec<TabId>,
    /// Every `Effect::WatchDownloads`, in order.
    pub watch_downloads: Vec<bool>,
    /// The download effects (`StartDownload`, `PauseDownload`, `ResumeDownload`,
    /// `CancelDownload`), in order.
    pub download_effects: Vec<Effect>,
    /// What the web engine says floats now, per tab (`WebEngine::pip_active`): a tab that is not
    /// here is one it cannot say anything about (`None`). A test sets it as the real view would be.
    pub pip_native: BTreeMap<TabId, bool>,
    /// The tabs `pip_active` was asked about, in order: a test shows the engine asks only when the
    /// sleeper runs, and only of its candidates.
    pub pip_asked: RefCell<Vec<TabId>>,
    /// While true, every `pip_active` panics (after recording the tab in `pip_asked`): a test shows
    /// that the engine survives a web engine whose native read crashes (R5).
    pub pip_panics: bool,
    /// The data store key of each tab's live view (see the type's docs).
    pub stores: BTreeMap<TabId, StoreKey>,
    /// The data store key each sleeping tab will wake on.
    pub naps: BTreeMap<TabId, StoreKey>,
    /// The `EraseStore` effects that succeeded: the keys, in order.
    pub erased: Vec<StoreKey>,
    /// The keys of the `EraseStore` effects made while a live view still used the store, in order.
    /// Empty in a browser that destroys every view of a store before it erases it.
    pub erased_in_use: Vec<StoreKey>,
    /// The values `WebEngine::seed_download_ids` was called with, in order.
    pub download_seeds: Vec<u64>,
    /// The tabs of the `Print` effects, in order (P3e).
    pub printed: Vec<TabId>,
    /// The `SavePage` effects, in order: the tab, the kind and the path (P3e).
    pub saved: Vec<(TabId, SaveKind, String)>,
    /// The `Inspect` effects, in order (P3e).
    pub inspected: Vec<(TabId, InspectPanel)>,
    /// The tabs of the `StopLoading` effects, in order (P3e).
    pub stopped: Vec<TabId>,
    /// The tabs of the `ReloadFromOrigin` effects, in order (P3e).
    pub reloaded_from_origin: Vec<TabId>,
    /// The tabs of the `PauseMedia` effects, in order (P3e).
    pub paused: Vec<TabId>,
    /// The `SetMuted` effects, in order (#6).
    pub muted: Vec<(TabId, bool)>,
    /// The tabs of the `StopCapture` effects, in order (#80).
    pub capture_stopped: Vec<TabId>,
    /// When `Some(bytes)`, each `SavePage` puts `WebEvent::PageSaved { Ok(bytes) }` for its reply in
    /// `answers` (`answering_saves`); `None`, a save is never answered (the timeout's test).
    pub save_bytes: Option<u64>,
    /// What the fake would send the engine on its own, in order: a test drains it
    /// (`std::mem::take`) and gives each to `Engine::on_web_event`.
    pub answers: Vec<WebEvent>,
    /// The passwords the page side holds for the vault (P4), as the forms script's `sent` leaves
    /// them in the real engine: a test puts one in before it sends `SignInSent`.
    pub holds: BTreeMap<HoldId, Secret>,
    /// The holds `vault_drop_hold` dropped, in order.
    pub dropped_holds: Vec<HoldId>,
    /// Every `vault_fill` that started (P4), in order (see `VaultFillSeen`).
    pub fills: RefCell<Vec<VaultFillSeen>>,
    /// What a `vault_fill`'s `done` answers (`true`: the page wrote). `true` by default.
    pub fill_writes: bool,
}

/// One `FakeWeb::vault_fill`: the tab, the site the page must be on, the username, and the
/// password handed over (`None`: a first step, the name only; `Secret`'s `Debug` hides it).
#[derive(Debug)]
pub struct VaultFillSeen {
    pub tab: TabId,
    pub site: Site,
    pub user: Username,
    pub secret: Option<Secret>,
}

impl FakeWeb {
    /// A web engine with no capabilities whose first surface is `SurfaceId(1)`.
    pub fn new() -> FakeWeb {
        FakeWeb {
            applied: Vec::new(),
            created: Vec::new(),
            reader_views: Vec::new(),
            restored: Vec::new(),
            destroyed: Vec::new(),
            rules_installed: 0,
            rules_removed: 0,
            caps: Capabilities::default(),
            next_surface: 1,
            fail_next: None,
            panic_next: false,
            refuse: None,
            live: BTreeSet::new(),
            overwritten: Vec::new(),
            pending: BTreeSet::new(),
            closed_by_page: BTreeSet::new(),
            adopted: Vec::new(),
            rejected: Vec::new(),
            externals: Vec::new(),
            gestures: Vec::new(),
            dialogs_open: BTreeMap::new(),
            dialog_answers: Vec::new(),
            stale_answers: Vec::new(),
            watch_downloads: Vec::new(),
            download_effects: Vec::new(),
            pip_native: BTreeMap::new(),
            pip_asked: RefCell::new(Vec::new()),
            pip_panics: false,
            stores: BTreeMap::new(),
            naps: BTreeMap::new(),
            erased: Vec::new(),
            erased_in_use: Vec::new(),
            download_seeds: Vec::new(),
            printed: Vec::new(),
            saved: Vec::new(),
            inspected: Vec::new(),
            stopped: Vec::new(),
            reloaded_from_origin: Vec::new(),
            paused: Vec::new(),
            muted: Vec::new(),
            capture_stopped: Vec::new(),
            save_bytes: None,
            answers: Vec::new(),
            holds: BTreeMap::new(),
            dropped_holds: Vec::new(),
            fills: RefCell::new(Vec::new()),
            fill_writes: true,
        }
    }

    /// The page side's fill, as `WkEngine::vault_fill` (P4): `Err` (and `done` is not called) when
    /// `tab` has no live view or the forms switch is off (the last `SetFormsEnabled` in `applied`);
    /// otherwise it is recorded in `fills` and `done(fill_writes)` runs at once.
    pub fn vault_fill(
        &self,
        tab: TabId,
        site: &Site,
        user: &Username,
        secret: Option<&Secret>,
        done: Box<dyn FnOnce(bool)>,
    ) -> Result<(), WebError> {
        if !self.live.contains(&tab) || !self.forms_on() {
            return Err(WebError::new("this tab does not fill"));
        }
        self.fills.borrow_mut().push(VaultFillSeen {
            tab,
            site: site.clone(),
            user: user.clone(),
            secret: secret.map(|s| Secret::new(s.expose().to_owned())),
        });
        done(self.fill_writes);
        Ok(())
    }

    /// Runs `f` on the password held as `hold`, if it is held (`WkEngine::vault_with_hold`).
    pub fn vault_with_hold<R>(&self, hold: HoldId, f: impl FnOnce(&Secret) -> R) -> Option<R> {
        self.holds.get(&hold).map(f)
    }

    /// Forgets the password held as `hold` (`WkEngine::vault_drop_hold`).
    pub fn vault_drop_hold(&mut self, hold: HoldId) {
        self.holds.remove(&hold);
        self.dropped_holds.push(hold);
    }

    /// Whether the last `SetFormsEnabled` this fake was given turned the forms script on (off when
    /// it was never given one, as the real engine starts).
    pub fn forms_on(&self) -> bool {
        self.applied
            .iter()
            .rev()
            .find_map(|e| match e {
                Effect::SetFormsEnabled { on } => Some(*on),
                _ => None,
            })
            .unwrap_or(false)
    }

    /// The same fake, answering every `SavePage` with `PageSaved { Ok(bytes) }` (in `answers`).
    pub fn answering_saves(mut self, bytes: u64) -> FakeWeb {
        self.save_bytes = Some(bytes);
        self
    }

    /// A page of `tab` asked something and the web engine kept the handler as `id` (a test does
    /// this before it sends `WebEvent::Dialog`, as the real engine does).
    pub fn raise_dialog(&mut self, tab: TabId, id: DialogId) {
        self.dialogs_open.insert(id, tab);
    }

    /// What the real engine does when `tab`'s page commits a new page or crashes, or its view
    /// goes: every handler it holds for the tab is answered with a cancel.
    pub fn cancel_dialogs_of(&mut self, tab: TabId) {
        let held: Vec<DialogId> = self
            .dialogs_open
            .iter()
            .filter(|(_, t)| **t == tab)
            .map(|(id, _)| *id)
            .collect();
        for id in held {
            self.dialogs_open.remove(&id);
            self.dialog_answers.push((id, DialogAnswer::Cancel));
        }
    }

    /// A page opened a window and the web engine made its view, pending (see the type's docs).
    pub fn open_pending(&mut self, surface: SurfaceId) {
        self.pending.insert(surface);
    }

    /// The page of the pending view `surface` closed it (`window.close()`) before the engine
    /// adopted it, as the real engine records it.
    pub fn close_pending_by_page(&mut self, surface: SurfaceId) {
        if self.pending.remove(&surface) {
            self.closed_by_page.insert(surface);
        }
    }

    /// A web engine that reports `caps`.
    pub fn with_caps(caps: Capabilities) -> FakeWeb {
        FakeWeb {
            caps,
            ..FakeWeb::new()
        }
    }

    /// The tabs that hold a live view, in id order.
    pub fn live(&self) -> Vec<TabId> {
        self.live.iter().copied().collect()
    }

    /// A view was made for `tab` (it had a view or a nap before: both are gone, as in the real
    /// engine; `RestoreView` takes its nap first).
    fn made_view(&mut self, tab: TabId) {
        if !self.live.insert(tab) {
            self.overwritten.push(tab);
        }
        self.stores.remove(&tab);
        self.naps.remove(&tab);
    }

    /// The data store key `tab`'s live view uses, if it has one made with a key.
    pub fn store_of(&self, tab: TabId) -> Option<&StoreKey> {
        self.stores.get(&tab)
    }

    fn new_surface(&mut self) -> SurfaceId {
        let id = SurfaceId(self.next_surface);
        self.next_surface = self.next_surface.saturating_add(1);
        id
    }
}

impl Default for FakeWeb {
    fn default() -> Self {
        FakeWeb::new()
    }
}

impl WebEngine for FakeWeb {
    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    fn pip_active(&self, tab: TabId) -> Option<bool> {
        if let Ok(mut asked) = self.pip_asked.try_borrow_mut() {
            asked.push(tab);
        }
        if self.pip_panics {
            // As `panic_next`: unwinds without the panic hook.
            std::panic::resume_unwind(Box::new("FakeWeb::pip_panics"));
        }
        self.pip_native.get(&tab).copied()
    }

    fn seed_download_ids(&mut self, next: u64) {
        self.download_seeds.push(next);
    }

    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
        self.applied.push(e.clone());
        if std::mem::take(&mut self.panic_next) {
            // `resume_unwind` unwinds like `panic!` without running the panic hook: a test run
            // prints nothing, and no lint objects.
            std::panic::resume_unwind(Box::new("FakeWeb::panic_next"));
        }
        if let Some(err) = self.fail_next.take() {
            return Err(err);
        }
        if self.refuse.is_some_and(|refused| refused(e)) {
            return Err(WebError::new("FakeWeb::refuse"));
        }
        Ok(match e {
            Effect::CreateView {
                tab,
                private,
                store,
                ..
            } => {
                self.created.push(*tab);
                self.made_view(*tab);
                if !*private {
                    self.stores.insert(*tab, store.clone());
                }
                Some(self.new_surface())
            }
            Effect::RestoreView { tab } => {
                self.restored.push(*tab);
                let nap = self.naps.remove(tab);
                self.made_view(*tab);
                if let Some(key) = nap {
                    self.stores.insert(*tab, key);
                }
                Some(self.new_surface())
            }
            Effect::CreateReaderView { tab, .. } => {
                self.reader_views.push(*tab);
                self.made_view(*tab);
                Some(self.new_surface())
            }
            Effect::DestroyView { tab, snapshot } => {
                self.destroyed.push(*tab);
                self.live.remove(tab);
                self.cancel_dialogs_of(*tab);
                // A sleeping tab keeps the store it had; a forgotten one keeps nothing. A tab with
                // no live view leaves what was kept as it was (the real engine does too).
                if let Some(key) = self.stores.remove(tab) {
                    if *snapshot {
                        self.naps.insert(*tab, key);
                    } else {
                        self.naps.remove(tab);
                    }
                } else if !*snapshot {
                    self.naps.remove(tab);
                }
                None
            }
            Effect::AnswerDialog { id, answer } => {
                if self.dialogs_open.remove(id).is_some() {
                    self.dialog_answers.push((*id, answer.clone()));
                } else {
                    self.stale_answers.push(*id);
                }
                None
            }
            Effect::AdoptView { tab, surface } => {
                if self.closed_by_page.remove(surface) {
                    return Err(WebError::closed_by_page(format!(
                        "pending view {} was closed by its page",
                        surface.0
                    )));
                }
                if !self.pending.remove(surface) {
                    return Err(WebError::new(format!("no pending view {}", surface.0)));
                }
                self.adopted.push((*tab, *surface));
                self.made_view(*tab);
                Some(*surface)
            }
            Effect::RejectView { surface } => {
                self.pending.remove(surface);
                self.closed_by_page.remove(surface);
                self.rejected.push(*surface);
                None
            }
            Effect::OpenExternal { url, confirmed } => {
                self.externals.push((url.clone(), *confirmed));
                None
            }
            Effect::GestureForTest { tab } => {
                self.gestures.push(*tab);
                None
            }
            Effect::InstallRules { .. } => {
                self.rules_installed += 1;
                None
            }
            Effect::RemoveRules => {
                self.rules_removed += 1;
                None
            }
            Effect::WatchDownloads { on } => {
                self.watch_downloads.push(*on);
                None
            }
            Effect::StartDownload { .. }
            | Effect::PauseDownload { .. }
            | Effect::ResumeDownload { .. }
            | Effect::AskToKeep { .. }
            | Effect::CancelDownload { .. } => {
                self.download_effects.push(e.clone());
                None
            }
            Effect::RevealInFinder { .. }
            | Effect::CopyText { .. }
            | Effect::SetPageZoom { .. }
            | Effect::Navigate { .. }
            | Effect::Reload { .. }
            | Effect::Back { .. }
            | Effect::Forward { .. }
            | Effect::FocusField
            | Effect::Eval { .. }
            | Effect::AgentSnapshot { .. }
            | Effect::AgentAct { .. }
            | Effect::AgentFillForm { .. }
            | Effect::AgentWaitFor { .. }
            | Effect::AgentFindRefs { .. }
            | Effect::AgentScreenshot { .. }
            | Effect::AgentNetworkBody { .. }
            | Effect::AgentPageShim { .. }
            | Effect::AgentStorage { .. }
            | Effect::AgentElementFacts { .. }
            | Effect::AgentCancel { .. }
            | Effect::Screenshot { .. }
            | Effect::Find { .. }
            | Effect::FindEnd { .. }
            | Effect::KillContentForTest { .. }
            | Effect::ResizeWindowForTest { .. }
            | Effect::Timer { .. }
            | Effect::SetHidden { .. }
            | Effect::StartPick { .. }
            | Effect::EndPick { .. }
            | Effect::PictureInPicture { .. }
            | Effect::AskLiveWork { .. }
            | Effect::UpdateFetchFeed { .. }
            | Effect::UpdateStage { .. }
            | Effect::FetchIcon { .. } => None,
            Effect::EraseStore { key } => {
                if matches!(key, StoreKey::World) {
                    return Err(WebError::new("the world's own data store is never erased"));
                }
                if self.stores.values().any(|used| used == key) {
                    self.erased_in_use.push(key.clone());
                }
                self.erased.push(key.clone());
                None
            }
            // `applied` keeps it; a test sends `WebEvent::DataCleared` itself.
            Effect::ClearData { .. } => None,
            Effect::SwitchProfile { .. } | Effect::DeleteProfile { .. } => None, // S3 implements
            Effect::Print { tab } => {
                self.printed.push(*tab);
                None
            }
            Effect::SavePage {
                tab,
                kind,
                path,
                reply,
            } => {
                self.saved.push((*tab, *kind, path.clone()));
                if let Some(bytes) = self.save_bytes {
                    self.answers.push(WebEvent::PageSaved {
                        reply: *reply,
                        value: Ok(bytes),
                    });
                }
                None
            }
            Effect::Inspect { tab, panel } => {
                self.inspected.push((*tab, *panel));
                None
            }
            Effect::StopLoading { tab } => {
                self.stopped.push(*tab);
                None
            }
            Effect::ReloadFromOrigin { tab } => {
                self.reloaded_from_origin.push(*tab);
                None
            }
            Effect::PauseMedia { tab } => {
                self.paused.push(*tab);
                None
            }
            Effect::SetMuted { tab, muted } => {
                self.muted.push((*tab, *muted));
                None
            }
            Effect::StopCapture { tab } => {
                self.capture_stopped.push(*tab);
                None
            }
            // Nothing to close here: `applied` keeps it for the tests.
            Effect::InspectorOff => None,
            // The app's (a panel, the share picker, the agent approval sheet): nothing for the
            // web engine.
            Effect::ChooseSavePath { .. }
            | Effect::Share { .. }
            | Effect::OpenWindow { .. }
            | Effect::CloseWindow { .. }
            | Effect::FocusWindow { .. }
            | Effect::AskAgentSession { .. }
            | Effect::AskAgentOrigin { .. }
            | Effect::AskAgentConfirm { .. }
            | Effect::ProveAgentConfirm { .. } => None,
            // Passwords (P4): the vault's are the app's, and the forms switch is kept in
            // `applied` for the tests.
            Effect::VaultLoadIndex
            | Effect::VaultFill { .. }
            | Effect::VaultCheckSignIn { .. }
            | Effect::VaultCompare { .. }
            | Effect::VaultSave { .. }
            | Effect::VaultDropHold { .. }
            | Effect::VaultDropPad { .. }
            | Effect::VaultReveal { .. }
            | Effect::VaultCopyPassword { .. }
            | Effect::VaultEdit { .. }
            | Effect::VaultDelete { .. }
            | Effect::VaultImport { .. }
            | Effect::VaultTrashFile
            | Effect::SetFormsEnabled { .. } => None,
        })
    }
}

// ---- the forms script's reports (P4), as a test sends them ----------------------------------

/// `WebEvent::SignInField`: a sign-in field of `tab`'s page `page` has the caret, at a fixed box.
pub fn sign_in_field(tab: TabId, page: SiteUrl, kind: FieldKind, wide: bool) -> WebEvent {
    WebEvent::SignInField {
        tab,
        page,
        kind,
        wide,
        rect: PageRect {
            x: 20.0,
            y: 100.0,
            w: 240.0,
            h: 28.0,
        },
    }
}

/// `WebEvent::SignInFieldLeft`.
pub fn sign_in_field_left(tab: TabId) -> WebEvent {
    WebEvent::SignInFieldLeft { tab }
}

/// `WebEvent::SignInSent`: a sign-in sent from `page` as `user`, its password held as `hold`.
pub fn sign_in_sent(tab: TabId, page: SiteUrl, user: Username, hold: HoldId) -> WebEvent {
    WebEvent::SignInSent {
        tab,
        page,
        user,
        hold,
    }
}

/// `WebEvent::SignInName`: a first step's name sent from `page`.
pub fn sign_in_name(tab: TabId, page: SiteUrl, user: Username) -> WebEvent {
    WebEvent::SignInName { tab, page, user }
}

/// `WebEvent::SignInFormsGone`.
pub fn sign_in_forms_gone(tab: TabId) -> WebEvent {
    WebEvent::SignInFormsGone { tab }
}

/// `WebEvent::SignInRefused`.
pub fn sign_in_refused(tab: TabId) -> WebEvent {
    WebEvent::SignInRefused { tab }
}

/// `WebEvent::SignInChecked`: the page's answer to `Effect::VaultCheckSignIn`.
pub fn sign_in_checked(tab: TabId, hold: HoldId, password_box: bool) -> WebEvent {
    WebEvent::SignInChecked {
        tab,
        hold,
        password_box,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::{ReplyId, StoreKey};

    fn create(tab: u64) -> Effect {
        Effect::CreateView {
            tab: TabId(tab),
            url: None,
            private: false,
            share_store_with: None,
            store: StoreKey::World,
        }
    }

    #[test]
    fn the_page_tool_effects_are_recorded_and_a_save_is_answered_when_asked() {
        let mut w = FakeWeb::new();
        let t = TabId(1);
        let save = |reply| Effect::SavePage {
            tab: t,
            kind: SaveKind::Pdf,
            path: "/tmp/a.pdf".to_owned(),
            reply: ReplyId(reply),
        };
        for effect in [
            Effect::Print { tab: t },
            save(1),
            Effect::Inspect {
                tab: t,
                panel: InspectPanel::Console,
            },
            Effect::StopLoading { tab: t },
            Effect::ReloadFromOrigin { tab: t },
            Effect::PauseMedia { tab: t },
        ] {
            assert_eq!(w.apply(&effect), Ok(None), "{effect:?}");
        }
        assert_eq!(w.printed, [t]);
        assert_eq!(w.saved, [(t, SaveKind::Pdf, "/tmp/a.pdf".to_owned())]);
        assert_eq!(w.inspected, [(t, InspectPanel::Console)]);
        assert_eq!(w.stopped, [t]);
        assert_eq!(w.reloaded_from_origin, [t]);
        assert_eq!(w.paused, [t]);
        assert!(w.answers.is_empty(), "not told to answer");
        let mut w = FakeWeb::new().answering_saves(77);
        assert_eq!(w.apply(&save(9)), Ok(None));
        assert_eq!(
            w.answers,
            [WebEvent::PageSaved {
                reply: ReplyId(9),
                value: Ok(77)
            }]
        );
    }

    #[test]
    fn the_store_and_profile_effects_are_accepted_and_change_no_view() {
        // S2 (erasing a store) and S3 (the profile swap) give the fake something to record; until
        // then it answers `None` and leaves the views as they are.
        let mut w = FakeWeb::new();
        w.apply(&create(1)).unwrap();
        let profile = emblem_primitives::ProfileId::personal();
        for effect in [
            Effect::EraseStore {
                key: StoreKey::Profile(profile.clone()),
            },
            Effect::SwitchProfile {
                profile: profile.clone(),
            },
            Effect::DeleteProfile { profile },
        ] {
            assert_eq!(w.apply(&effect), Ok(None), "{effect:?}");
        }
        assert_eq!(w.live(), [TabId(1)]);
        assert_eq!(w.created, [TabId(1)]);
        assert!(w.destroyed.is_empty());
    }

    fn create_on(tab: u64, key: StoreKey) -> Effect {
        Effect::CreateView {
            tab: TabId(tab),
            url: None,
            private: false,
            share_store_with: None,
            store: key,
        }
    }

    fn space(n: u64) -> StoreKey {
        StoreKey::Space(
            emblem_primitives::ProfileId::personal(),
            emblem_primitives::SpaceId::from_raw(n),
        )
    }

    fn destroy(tab: u64, snapshot: bool) -> Effect {
        Effect::DestroyView {
            tab: TabId(tab),
            snapshot,
        }
    }

    #[test]
    fn a_view_keeps_the_store_key_it_was_made_with_through_sleep_and_restore() {
        let mut w = FakeWeb::new();
        w.apply(&create_on(1, space(2))).unwrap();
        w.apply(&create(2)).unwrap();
        assert_eq!(w.store_of(TabId(1)), Some(&space(2)));
        assert_eq!(w.store_of(TabId(2)), Some(&StoreKey::World));
        // Asleep: the view is gone, the key is kept for the wake.
        w.apply(&destroy(1, true)).unwrap();
        assert_eq!(w.store_of(TabId(1)), None);
        assert_eq!(w.naps.get(&TabId(1)), Some(&space(2)));
        w.apply(&Effect::RestoreView { tab: TabId(1) }).unwrap();
        assert_eq!(
            w.store_of(TabId(1)),
            Some(&space(2)),
            "woke on the same store"
        );
        assert!(w.naps.is_empty());
        // Forgotten: nothing is kept.
        w.apply(&destroy(2, true)).unwrap();
        w.apply(&destroy(2, false)).unwrap();
        assert!(w.naps.is_empty() && w.store_of(TabId(2)).is_none());
        // Destroying a tab that has no view leaves a nap as it was.
        w.apply(&destroy(1, true)).unwrap();
        w.apply(&destroy(1, true)).unwrap();
        assert_eq!(w.naps.get(&TabId(1)), Some(&space(2)));
    }

    #[test]
    fn a_second_create_view_replaces_the_key_and_drops_the_nap() {
        let mut w = FakeWeb::new();
        w.apply(&create_on(1, space(2))).unwrap();
        // The tab moves to another space while it has a view: noted, and the key follows.
        w.apply(&create_on(1, space(3))).unwrap();
        assert_eq!(w.store_of(TabId(1)), Some(&space(3)));
        assert_eq!(w.overwritten, [TabId(1)]);
        // While it sleeps: the nap goes, the new view is on the new key.
        w.apply(&destroy(1, true)).unwrap();
        w.apply(&create_on(1, space(4))).unwrap();
        assert!(w.naps.is_empty());
        assert_eq!(w.store_of(TabId(1)), Some(&space(4)));
    }

    #[test]
    fn private_and_reader_views_have_no_store_key() {
        let mut w = FakeWeb::new();
        w.apply(&Effect::CreateView {
            tab: TabId(1),
            url: None,
            private: true,
            share_store_with: None,
            store: space(2),
        })
        .unwrap();
        assert_eq!(w.store_of(TabId(1)), None, "a private tab ignores the key");
        w.apply(&create_on(2, space(2))).unwrap();
        w.apply(&Effect::CreateReaderView {
            tab: TabId(2),
            source: emblem_primitives::SiteUrl::parse("https://example.com/").unwrap(),
            html: String::new(),
        })
        .unwrap();
        assert_eq!(
            w.store_of(TabId(2)),
            None,
            "a reading view has its own store"
        );
    }

    #[test]
    fn erase_is_recorded_the_world_is_refused_and_a_store_in_use_is_noted() {
        let mut w = FakeWeb::new();
        w.apply(&create_on(1, space(2))).unwrap();
        // The order the engine uses: every view of the store goes first.
        w.apply(&destroy(1, false)).unwrap();
        assert_eq!(w.apply(&Effect::EraseStore { key: space(2) }), Ok(None));
        assert_eq!(w.erased, [space(2)]);
        assert!(w.erased_in_use.is_empty());
        // A store a live view still uses is noted (the real engine would be refused by WebKit).
        w.apply(&create_on(2, space(3))).unwrap();
        w.apply(&Effect::EraseStore { key: space(3) }).unwrap();
        assert_eq!(w.erased_in_use, [space(3)]);
        // The world's own store is never erased.
        let refused = w.apply(&Effect::EraseStore {
            key: StoreKey::World,
        });
        assert!(refused.is_err());
        assert_eq!(w.erased, [space(2), space(3)]);
    }

    #[test]
    fn the_download_id_seeds_are_recorded_in_order() {
        let mut w = FakeWeb::new();
        assert!(w.download_seeds.is_empty());
        w.seed_download_ids(500);
        w.seed_download_ids(3);
        assert_eq!(w.download_seeds, [500, 3]);
    }

    #[test]
    fn create_view_answers_with_a_new_surface_each_time() {
        let mut w = FakeWeb::new();
        assert_eq!(w.apply(&create(1)), Ok(Some(SurfaceId(1))));
        assert_eq!(w.apply(&create(2)), Ok(Some(SurfaceId(2))));
        assert_eq!(w.created, [TabId(1), TabId(2)]);
        w.next_surface = 40;
        assert_eq!(
            w.apply(&Effect::RestoreView { tab: TabId(1) }),
            Ok(Some(SurfaceId(40)))
        );
        assert_eq!(w.restored, [TabId(1)]);
    }

    #[test]
    fn live_views_follow_create_restore_and_destroy() {
        let mut w = FakeWeb::new();
        w.apply(&create(2)).unwrap();
        w.apply(&create(1)).unwrap();
        assert_eq!(w.live(), [TabId(1), TabId(2)]);
        let destroy = |t| Effect::DestroyView {
            tab: TabId(t),
            snapshot: true,
        };
        w.apply(&destroy(2)).unwrap();
        assert_eq!(w.live(), [TabId(1)]);
        w.apply(&Effect::RestoreView { tab: TabId(2) }).unwrap();
        assert_eq!(w.live(), [TabId(1), TabId(2)]);
        // Destroying a tab with no view is fine and changes nothing.
        w.apply(&destroy(9)).unwrap();
        assert_eq!(w.live(), [TabId(1), TabId(2)]);
        assert!(w.overwritten.is_empty());
        // A second view for a tab that has one is noted.
        w.apply(&create(1)).unwrap();
        w.apply(&Effect::RestoreView { tab: TabId(2) }).unwrap();
        assert_eq!(w.overwritten, [TabId(1), TabId(2)]);
        // A refused effect changes nothing.
        w.fail_next = Some(WebError::new("no"));
        assert!(w.apply(&create(5)).is_err());
        assert_eq!(w.live(), [TabId(1), TabId(2)]);
    }

    #[test]
    fn other_effects_answer_none_and_are_recorded() {
        let mut w = FakeWeb::new();
        let fx = [
            Effect::DestroyView {
                tab: TabId(3),
                snapshot: true,
            },
            Effect::InstallRules {
                json: "[]".to_owned(),
                hash: [0; 32],
            },
            Effect::RemoveRules,
            Effect::FocusField,
            Effect::Timer {
                after_ms: 5,
                reply: ReplyId(1),
            },
        ];
        for e in &fx {
            assert_eq!(w.apply(e), Ok(None), "{e:?}");
        }
        assert_eq!(w.destroyed, [TabId(3)]);
        assert_eq!(w.rules_installed, 1);
        assert_eq!(w.rules_removed, 1);
        assert_eq!(w.applied, fx);
        assert!(w.created.is_empty());
    }

    #[test]
    fn fail_next_fails_one_effect_then_works_again() {
        let mut w = FakeWeb::new();
        w.fail_next = Some(WebError::new("view gone"));
        assert_eq!(w.apply(&create(1)), Err(WebError::new("view gone")));
        assert!(w.fail_next.is_none());
        // The failed effect was received, but made nothing.
        assert_eq!(w.applied, [create(1)]);
        assert!(w.created.is_empty());
        assert_eq!(w.apply(&create(2)), Ok(Some(SurfaceId(1))));
    }

    #[test]
    fn refuse_refuses_its_kind_until_cleared() {
        let mut w = FakeWeb::new();
        w.refuse = Some(|e| matches!(e, Effect::RestoreView { .. }));
        let restore = Effect::RestoreView { tab: TabId(1) };
        assert!(w.apply(&restore).is_err());
        assert!(w.apply(&restore).is_err());
        assert_eq!(w.apply(&create(2)), Ok(Some(SurfaceId(1))));
        assert!(w.restored.is_empty());
        assert_eq!(w.live(), [TabId(2)]);
        w.refuse = None;
        assert_eq!(w.apply(&restore), Ok(Some(SurfaceId(2))));
        assert_eq!(w.applied.len(), 4);
    }

    #[test]
    fn panic_next_panics_once_after_recording_the_effect() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let mut w = FakeWeb::new();
        w.panic_next = true;
        let caught = catch_unwind(AssertUnwindSafe(|| w.apply(&create(1))));
        assert!(caught.is_err());
        assert!(!w.panic_next, "it panics once");
        assert_eq!(w.applied, [create(1)]);
        assert!(w.created.is_empty());
        assert_eq!(w.apply(&create(2)), Ok(Some(SurfaceId(1))));
    }

    #[test]
    fn a_pending_view_is_adopted_once_or_rejected() {
        let mut w = FakeWeb::new();
        w.open_pending(SurfaceId(70));
        w.open_pending(SurfaceId(71));
        assert!(w.live().is_empty(), "a pending view is no tab's");
        let adopt = Effect::AdoptView {
            tab: TabId(4),
            surface: SurfaceId(70),
        };
        assert_eq!(w.apply(&adopt), Ok(Some(SurfaceId(70))));
        assert_eq!(w.live(), [TabId(4)]);
        assert!(w.apply(&adopt).is_err(), "not pending any more");
        let reject = Effect::RejectView {
            surface: SurfaceId(71),
        };
        assert_eq!(w.apply(&reject), Ok(None));
        assert!(w.pending.is_empty());
        // Rejecting one that is gone is fine.
        assert_eq!(w.apply(&reject), Ok(None));
        assert_eq!(w.rejected, [SurfaceId(71), SurfaceId(71)]);
    }

    #[test]
    fn it_says_what_a_test_set_floats_and_notes_who_was_asked() {
        let mut w = FakeWeb::new();
        w.pip_native.insert(TabId(1), true);
        w.pip_native.insert(TabId(2), false);
        assert_eq!(w.pip_active(TabId(1)), Some(true));
        assert_eq!(w.pip_active(TabId(2)), Some(false));
        // A tab nothing was set for is one it cannot say anything about.
        assert_eq!(w.pip_active(TabId(3)), None);
        assert_eq!(*w.pip_asked.borrow(), [TabId(1), TabId(2), TabId(3)]);
    }

    #[test]
    fn it_reports_the_capabilities_it_was_given() {
        assert_eq!(FakeWeb::new().capabilities(), Capabilities::default());
        let caps = Capabilities {
            kill_for_test: true,
            ..Capabilities::default()
        };
        assert!(FakeWeb::with_caps(caps).capabilities().kill_for_test);
        assert!(!FakeWeb::with_caps(caps).capabilities().pip);
    }
}
