//! What the app does for each vault effect (P4): load the index, fill, compare, save, edit,
//! delete, reveal, copy, import, and the Trash offer.
//!
//! **Two halves.** The `Keeper` decides: for an effect (`start`) and for each answer that comes
//! back (`answer`) it says what is to happen next, as `Step`s, and holds the vault's app-side
//! state (the ids of this run, the pads, the copy waiting to be cleared, the password shown, the
//! import). It does no I/O itself, so the tests drive it with the testkit's fakes and a fake clock.
//! `run` is the GPUI driver: a store call goes to GPUI's background executor (a real-world read can
//! block on the system's prompt; the main thread never waits on one), the authenticator and the
//! pasteboard are asked on the main thread, a timer is one GPUI timer, and the answers to the
//! engine are its internal commands (`vault.indexLoaded`, `vault.compared`, `vault.imported`)
//! through `Browser::internal`.
//!
//! **Secrets.** The engine names them by `LoginId`, `HoldId` and `PadId` only; the app resolves
//! those here and hands a secret straight to the keychain, the pasteboard, the page's fill or the
//! reveal, then drops it. A hold is copied out of the web engine and dropped there at once for a
//! save; a compare runs inside `vault_with_hold`. No `Step`, `Done` or notice prints a secret, a
//! username or a site and username pair; a log line names an operation and an error code.
//!
//! **Order (R3).** Reveal and copy ask the authenticator first; only an allow reads the keychain.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use emblem_domain::vault::{Kept, import::ImportReport};
use emblem_domain::vault::{REVEAL_MS, Site};
use emblem_engine::{Effect, ImportSource, KeptItem, SaveMode, VaultError, VaultStore, WebError};
use emblem_primitives::{Clock, HoldId, LoginId, Millis, Secret, SecretRef, TabId, Username};
use gpui::{AsyncApp, Context, Global, WeakEntity};
use serde_json::{Value, json};

use super::backend::{ForeignVault, VaultBackend};
use super::clip::Clip;
use super::import::{self, Import, ImportFail};
use super::pad::Pads;
use super::reveal::Reveal;
use crate::app::{Browser, with_weak_browser};
use crate::platform::PageEngine;
use crate::ui::notice::Notice;
use crate::wiring::{SystemClock, log};

// ---- what the person hears ----------------------------------------------------------------------

/// A fill that found no sign-in fields to write into.
pub const FIELDS_GONE: &str = "Couldn't find the sign-in fields anymore";
/// A keychain call that failed or was refused (a Deny in the system's prompt included).
pub const REFUSED: &str = "The keychain refused it";
/// An add (Add…, a "Save password?" with no saved login to update, an edit onto another's name)
/// that found a sign-in saved already for that site and username: nothing was overwritten (V-M4).
pub const SAVED_ALREADY: &str = "A password for that site and username is saved already";
/// A login the index named that this run no longer knows.
pub const GONE: &str = "That password isn't saved anymore";
/// The Trash offer went.
pub const TRASHED: &str = "Moved the file to the Trash";
/// The Trash offer failed.
pub const NOT_TRASHED: &str = "Couldn't move the file to the Trash";
/// The CSV panel's message.
pub const PICK_CSV: &str =
    "Choose a passwords file (CSV) exported from a browser or a password manager";

/// "Password copied (cleared in 90 s)" for a clear after `after_ms`.
pub fn copied_notice(after_ms: u64) -> String {
    format!("Password copied (cleared in {} s)", after_ms / 1000)
}

/// The reason the system's sheet shows for a reveal or a copy of `site`'s password.
pub fn reason(copy: bool, site: &Site) -> String {
    let verb = if copy { "copy" } else { "show" };
    format!("{verb} the password for {}", site.host())
}

// ---- the ids of this run ------------------------------------------------------------------------

/// The `LoginId`s of this run: one per (site, username), kept while the item is in the keychain.
#[derive(Debug, Default)]
pub struct Ids {
    next: u64,
    of: BTreeMap<(Site, Username), LoginId>,
    by: BTreeMap<LoginId, (Site, Username)>,
}

impl Ids {
    /// The index of `items`: each keeps the id it had, a new one gets the next, and the ids of
    /// items that went are forgotten.
    pub fn assign(&mut self, items: Vec<KeptItem>) -> Vec<Kept> {
        let mut of = BTreeMap::new();
        let mut by = BTreeMap::new();
        let mut kept = Vec::with_capacity(items.len());
        for item in items {
            let key = (item.site.clone(), item.user.clone());
            if of.contains_key(&key) {
                continue;
            }
            let id = match self.of.get(&key) {
                Some(id) => *id,
                None => {
                    self.next = self.next.saturating_add(1);
                    LoginId(self.next)
                }
            };
            of.insert(key.clone(), id);
            by.insert(id, key);
            kept.push(Kept {
                id,
                site: item.site,
                user: item.user,
                last_used_s: item.last_used_s,
            });
        }
        self.of = of;
        self.by = by;
        kept
    }

    /// The (site, username) of `login`, if this run knows it.
    pub fn get(&self, login: LoginId) -> Option<&(Site, Username)> {
        self.by.get(&login)
    }
}

// ---- what the keeper asks for ---------------------------------------------------------------------

/// The stores a background job may use.
#[derive(Clone)]
pub struct Stores {
    pub store: Arc<dyn VaultStore>,
    pub search: Option<Arc<dyn ForeignVault>>,
}

/// A store call for the background executor.
pub struct Job(Box<dyn FnOnce(&Stores) -> Done + Send>);

impl Job {
    fn new(f: impl FnOnce(&Stores) -> Done + Send + 'static) -> Job {
        Job(Box::new(f))
    }

    /// Runs the job (off the main thread in the app; inline in the tests).
    pub fn run(self, stores: &Stores) -> Done {
        (self.0)(stores)
    }
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Job")
    }
}

/// What a read is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    /// Fill `tab`'s page on `site` (the page's site) with `user` and the secret.
    Fill {
        tab: TabId,
        site: Site,
        user: Username,
        login: LoginId,
    },
    Reveal(LoginId),
    Copy {
        login: LoginId,
        clear_after_ms: u64,
    },
}

/// What a proof was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proving {
    Reveal(LoginId),
    Copy { login: LoginId, clear_after_ms: u64 },
}

/// A timer's errand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    /// Hide reveal `serial`.
    Hide(u64),
    /// Clear copy `serial` if the clipboard is still ours.
    Clear(u64),
}

/// An internal command's params. `Debug` names the keys only: an index holds usernames, and a
/// step's `Debug` never shows a site and username pair.
pub struct Wire(pub Value);

impl std::fmt::Debug for Wire {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let keys: Vec<&str> = self
            .0
            .as_object()
            .map(|o| o.keys().map(String::as_str).collect())
            .unwrap_or_default();
        write!(f, "Wire({keys:?})")
    }
}

/// What is to happen next.
#[derive(Debug)]
pub enum Step {
    /// A store call, off the main thread; its answer comes back to `answer`.
    Off(Job),
    /// Ask the person (`Authenticator::prove`); the answer comes back as `Done::Proved`.
    Prove { reason: String, then: Proving },
    /// An internal command to the engine (its params hold usernames: `Wire`'s `Debug` hides them).
    Tell(&'static str, Wire),
    /// A line in the notice bar.
    Notice(String),
    /// Fill the page (main thread, the web engine); comes back as `Done::Filled`. The secret drops
    /// once handed over.
    Fill {
        tab: TabId,
        site: Site,
        user: Username,
        secret: Option<Secret>,
        login: LoginId,
    },
    /// Compare the password held as `hold` with what the keychain gave (inside
    /// `vault_with_hold`), then `vault.compared`. Unreadable is `same: false`.
    Compare {
        hold: HoldId,
        read: Result<Secret, VaultError>,
    },
    /// One one-shot timer; comes back as `Done::Due`.
    After { ms: u64, wake: Wake },
    /// The page shows what changed (a reveal came or went).
    Redraw,
    /// The CSV panel; comes back as `Done::Picked`.
    PickCsv,
    /// Move the file to the Trash; comes back as `Done::Trashed`.
    Trash(PathBuf),
}

/// An answer for the keeper.
#[derive(Debug)]
pub enum Done {
    Listed(Result<Vec<KeptItem>, VaultError>),
    Read {
        purpose: Purpose,
        result: Result<Secret, VaultError>,
    },
    QuietRead {
        hold: HoldId,
        result: Result<Secret, VaultError>,
    },
    /// A save, edit, delete or touch: how many of its calls failed, and how many add-only writes
    /// found the sign-in saved already (nothing overwritten).
    Wrote {
        what: &'static str,
        failed: usize,
        saved_already: usize,
    },
    Imported(Result<ImportReport, ImportFail>),
    Proved(Proving, bool),
    Filled {
        login: LoginId,
        ok: bool,
    },
    Due(Wake),
    Picked(Option<PathBuf>),
    Trashed(bool),
}

/// The web engine's half of the vault: the passwords it holds and the page's fill (`WkEngine`;
/// the testkit's `FakeWeb` in the tests, so the keeper is driven through the very calls the app
/// makes).
pub trait Holds {
    /// A copy of the password held as `hold` (for a save), if it is still held.
    fn copy_hold(&self, hold: HoldId) -> Option<Secret>;
    /// Whether the password held as `hold` is `other` (constant time), if it is still held.
    fn same_as_hold(&self, hold: HoldId, other: &Secret) -> Option<bool>;
    /// Forgets the password held as `hold`.
    fn drop_hold(&mut self, hold: HoldId);
    /// Fills `tab`'s page on `site` (Stream C's `vault_fill`): `done` gets whether the page wrote;
    /// `Err`, and `done` is never called, when the fill cannot start.
    fn fill(
        &self,
        tab: TabId,
        site: &Site,
        user: &Username,
        secret: Option<&Secret>,
        done: Box<dyn FnOnce(bool)>,
    ) -> Result<(), WebError>;
}

impl Holds for PageEngine {
    fn copy_hold(&self, hold: HoldId) -> Option<Secret> {
        self.vault_with_hold(hold, |s| Secret::new(s.expose().to_owned()))
    }

    fn same_as_hold(&self, hold: HoldId, other: &Secret) -> Option<bool> {
        self.vault_with_hold(hold, |s| s.same_as(other))
    }

    fn drop_hold(&mut self, hold: HoldId) {
        self.vault_drop_hold(hold);
    }

    fn fill(
        &self,
        tab: TabId,
        site: &Site,
        user: &Username,
        secret: Option<&Secret>,
        done: Box<dyn FnOnce(bool)>,
    ) -> Result<(), WebError> {
        self.vault_fill(tab, site, user, secret, done)
    }
}

// ---- the keeper -----------------------------------------------------------------------------------

/// The vault's app half: the backend and the secrets held for a moment.
pub struct Keeper {
    pub backend: VaultBackend,
    pub ids: Ids,
    pub pads: Pads,
    pub clip: Clip,
    pub reveal: Reveal,
    pub import: Import,
    clock: Arc<dyn Clock + Send + Sync>,
    /// A list is out (its answer has not come): a `VaultLoadIndex` meanwhile asks for no other.
    listing: bool,
    /// The last list failed (V-L8): the Passwords page says so and offers to try again; the next
    /// need (a field, the page, Try Again) lists again.
    list_failed: bool,
}

impl Keeper {
    pub fn new(backend: VaultBackend, clock: Arc<dyn Clock + Send + Sync>) -> Keeper {
        Keeper {
            backend,
            ids: Ids::default(),
            pads: Pads::default(),
            clip: Clip::default(),
            reveal: Reveal::default(),
            import: Import::default(),
            clock,
            listing: false,
            list_failed: false,
        }
    }

    fn now(&self) -> Millis {
        self.clock.now()
    }

    fn now_s(&self) -> u64 {
        self.now().0 / 1000
    }

    /// The stores a job may use.
    pub fn stores(&self) -> Stores {
        Stores {
            store: Arc::clone(&self.backend.store),
            search: self.backend.search.clone(),
        }
    }

    fn list(&mut self) -> Step {
        self.listing = true;
        self.list_failed = false;
        Step::Off(Job::new(|s| Done::Listed(s.store.list())))
    }

    /// Whether the last list failed and none has worked since (the Passwords page's "Try Again").
    pub fn list_failed(&self) -> bool {
        self.list_failed
    }

    /// The app quits (V-M1): a copied password still waiting for its 90 s timer is cleared now if
    /// nothing was copied since (the timer dies with the process); what is shown and the pads go.
    pub fn on_quit(&mut self) {
        self.clip.quit(self.backend.board.as_mut());
        self.forget_page();
    }

    fn read(site: Site, user: Username, purpose: Purpose) -> Step {
        Step::Off(Job::new(move |s| Done::Read {
            purpose,
            result: s.store.read(&site, &user),
        }))
    }

    /// The secret `secret` names: a hold copied out of the web engine and dropped there at once,
    /// or a pad taken.
    fn resolve(&mut self, secret: SecretRef, held: &mut dyn Holds) -> Option<Secret> {
        match secret {
            SecretRef::Hold(hold) => {
                let copy = held.copy_hold(hold);
                held.drop_hold(hold);
                copy
            }
            SecretRef::Pad(pad) => self.pads.take(pad),
        }
    }

    /// What to do for `effect`. Not a vault effect: nothing.
    pub fn start(&mut self, effect: &Effect, held: &mut dyn Holds) -> Vec<Step> {
        match effect {
            // One list at a time (bounded: a failed one is tried again only by the next need).
            Effect::VaultLoadIndex if self.listing => vec![],
            Effect::VaultLoadIndex => vec![self.list()],
            Effect::VaultFill {
                tab,
                site,
                login,
                name_only,
            } => {
                let Some((own_site, user)) = self.ids.get(*login).cloned() else {
                    return vec![Step::Notice(GONE.to_owned())];
                };
                if *name_only {
                    return vec![Step::Fill {
                        tab: *tab,
                        site: site.clone(),
                        user,
                        secret: None,
                        login: *login,
                    }];
                }
                vec![Keeper::read(
                    own_site,
                    user.clone(),
                    Purpose::Fill {
                        tab: *tab,
                        site: site.clone(),
                        user,
                        login: *login,
                    },
                )]
            }
            // The web engine's (Stream C routes it there); nothing for the keeper.
            Effect::VaultCheckSignIn { .. } => vec![],
            Effect::VaultCompare { hold, login } => {
                let hold = *hold;
                let Some((site, user)) = self.ids.get(*login).cloned() else {
                    return vec![Step::Tell("vault.compared", Wire(compared(hold, false)))];
                };
                vec![Step::Off(Job::new(move |s| Done::QuietRead {
                    hold,
                    result: s.store.read_quiet(&site, &user),
                }))]
            }
            Effect::VaultSave {
                secret,
                site,
                user,
                replace,
            } => {
                let Some(secret) = self.resolve(*secret, held) else {
                    return vec![Step::Notice(REFUSED.to_owned())];
                };
                let site = site.clone();
                let user = user.clone();
                // V-M4: only the explicit update of a login this run knows, under its own name,
                // replaces; everything else (Add, a prompt with nothing to update) is add-only.
                let known = (*replace).and_then(|r| self.ids.get(r).cloned());
                let mode = if known.as_ref() == Some(&(site.clone(), user.clone())) {
                    SaveMode::Replace
                } else {
                    SaveMode::AddOnly
                };
                let old = known.filter(|old| *old != (site.clone(), user.clone()));
                let at = self.now_s();
                vec![Step::Off(Job::new(move |s| {
                    let mut failed = 0;
                    let mut saved_already = 0;
                    match s.store.save(&site, &user, &secret, Some(at), mode) {
                        Ok(()) => {
                            if let Some((old_site, old_user)) = old
                                && s.store.delete(&old_site, &old_user).is_err()
                            {
                                failed += 1;
                            }
                        }
                        Err(VaultError::Duplicate) => saved_already += 1,
                        Err(_) => failed += 1,
                    }
                    drop(secret);
                    Done::Wrote {
                        what: "save",
                        failed,
                        saved_already,
                    }
                }))]
            }
            Effect::VaultDropHold { hold } => {
                held.drop_hold(*hold);
                vec![]
            }
            Effect::VaultDropPad { pad } => {
                self.pads.drop_pad(*pad);
                vec![]
            }
            Effect::VaultReveal { login } => match self.ids.get(*login) {
                Some((site, _)) => vec![Step::Prove {
                    reason: reason(false, site),
                    then: Proving::Reveal(*login),
                }],
                None => vec![Step::Notice(GONE.to_owned())],
            },
            Effect::VaultCopyPassword {
                login,
                clear_after_ms,
            } => match self.ids.get(*login) {
                Some((site, _)) => vec![Step::Prove {
                    reason: reason(true, site),
                    then: Proving::Copy {
                        login: *login,
                        clear_after_ms: *clear_after_ms,
                    },
                }],
                None => vec![Step::Notice(GONE.to_owned())],
            },
            Effect::VaultEdit {
                login,
                site,
                user,
                secret,
            } => {
                let new_secret = (*secret).and_then(|r| self.resolve(r, held));
                if secret.is_some() && new_secret.is_none() {
                    return vec![Step::Notice(REFUSED.to_owned())];
                }
                let Some((old_site, old_user)) = self.ids.get(*login).cloned() else {
                    return vec![Step::Notice(GONE.to_owned())];
                };
                let site = site.clone();
                let user = user.clone();
                vec![Step::Off(Job::new(move |s| {
                    let wrote = edit(
                        s.store.as_ref(),
                        (&old_site, &old_user),
                        (&site, &user),
                        new_secret,
                    );
                    Done::Wrote {
                        what: "edit",
                        failed: usize::from(wrote.is_err_and(|e| e != VaultError::Duplicate)),
                        saved_already: usize::from(wrote == Err(VaultError::Duplicate)),
                    }
                }))]
            }
            Effect::VaultDelete { logins } => {
                let gone: Vec<(Site, Username)> = logins
                    .iter()
                    .filter_map(|l| self.ids.get(*l).cloned())
                    .collect();
                let unknown = logins.len().saturating_sub(gone.len());
                vec![Step::Off(Job::new(move |s| {
                    let failed = gone
                        .iter()
                        .filter(|(site, user)| s.store.delete(site, user).is_err())
                        .count();
                    Done::Wrote {
                        what: "delete",
                        failed: failed + unknown,
                        saved_already: 0,
                    }
                }))]
            }
            Effect::VaultImport { source } => {
                if self.import.running {
                    return vec![];
                }
                self.import.running = true;
                match source {
                    ImportSource::Csv => vec![Step::PickCsv],
                    ImportSource::SearchKeychain => vec![Step::Off(Job::new(|s| {
                        Done::Imported(match &s.search {
                            Some(search) => {
                                import::import_search(search.as_ref(), s.store.as_ref())
                            }
                            None => Err(ImportFail::Keychain),
                        })
                    }))],
                }
            }
            Effect::VaultTrashFile => match self.import.path.take() {
                Some(path) => vec![Step::Trash(path)],
                None => vec![],
            },
            // Not the vault's: `wiring::AppWeb` never puts another effect in `Owed::vault`.
            _ => vec![],
        }
    }

    /// What to do with `done`; `on`: the `passwords` flag is on NOW (V-L7). An answer that comes
    /// after the flag went off makes no keychain, LocalAuthentication, fill or reveal step: its
    /// secret drops, and only what tidies up runs (a reveal's hide, the clipboard's clear, an
    /// import's end).
    pub fn answer(&mut self, done: Done, on: bool) -> Vec<Step> {
        if !on {
            return self.answer_off(done);
        }
        match done {
            Done::Listed(Ok(items)) => {
                self.listing = false;
                self.list_failed = false;
                let kept = self.ids.assign(items);
                vec![Step::Tell(
                    "vault.indexLoaded",
                    Wire(json!({ "entries": kept })),
                )]
            }
            Done::Listed(Err(e)) => {
                log(&format!("vault list: {e:?}"));
                self.listing = false;
                self.list_failed = true;
                vec![Step::Notice(REFUSED.to_owned()), Step::Redraw]
            }
            Done::Read { purpose, result } => match (purpose, result) {
                (
                    Purpose::Fill {
                        tab,
                        site,
                        user,
                        login,
                    },
                    Ok(secret),
                ) => vec![Step::Fill {
                    tab,
                    site,
                    user,
                    secret: Some(secret),
                    login,
                }],
                (Purpose::Reveal(login), Ok(secret)) => {
                    let until = Millis(self.now().0.saturating_add(REVEAL_MS));
                    let serial = self.reveal.show(login, secret, until);
                    vec![
                        Step::Redraw,
                        Step::After {
                            ms: REVEAL_MS,
                            wake: Wake::Hide(serial),
                        },
                    ]
                }
                (
                    Purpose::Copy {
                        login: _,
                        clear_after_ms,
                    },
                    Ok(secret),
                ) => {
                    let put = self.backend.board.put(&secret);
                    drop(secret);
                    match put {
                        Ok(count) => {
                            let serial = self.clip.copied(count, self.now(), clear_after_ms);
                            vec![
                                Step::Notice(copied_notice(clear_after_ms)),
                                Step::After {
                                    ms: clear_after_ms,
                                    wake: Wake::Clear(serial),
                                },
                            ]
                        }
                        Err(e) => {
                            log(&format!("vault copy: {e:?}"));
                            vec![Step::Notice(REFUSED.to_owned())]
                        }
                    }
                }
                (_, Err(e)) => {
                    log(&format!("vault read: {e:?}"));
                    vec![Step::Notice(REFUSED.to_owned())]
                }
            },
            Done::QuietRead { hold, result } => vec![Step::Compare { hold, read: result }],
            Done::Wrote {
                what,
                failed,
                saved_already,
            } => {
                let mut steps = vec![self.list()];
                if failed > 0 {
                    log(&format!("vault {what}: {failed} failed"));
                    steps.push(Step::Notice(REFUSED.to_owned()));
                } else if saved_already > 0 {
                    log(&format!("vault {what}: {saved_already} saved already"));
                    steps.push(Step::Notice(SAVED_ALREADY.to_owned()));
                }
                steps
            }
            Done::Imported(Ok(report)) => {
                self.import.running = false;
                if !report.plaintext_file {
                    self.import.path = None;
                }
                vec![
                    Step::Tell("vault.imported", Wire(json!({ "report": report }))),
                    self.list(),
                ]
            }
            Done::Imported(Err(fail)) => {
                self.import.running = false;
                self.import.path = None;
                vec![Step::Notice(import::sentence(fail).to_owned())]
            }
            Done::Proved(_, false) => vec![],
            Done::Proved(then, true) => {
                let (login, purpose) = match then {
                    Proving::Reveal(login) => (login, Purpose::Reveal(login)),
                    Proving::Copy {
                        login,
                        clear_after_ms,
                    } => (
                        login,
                        Purpose::Copy {
                            login,
                            clear_after_ms,
                        },
                    ),
                };
                match self.ids.get(login).cloned() {
                    Some((site, user)) => vec![Keeper::read(site, user, purpose)],
                    None => vec![Step::Notice(GONE.to_owned())],
                }
            }
            Done::Filled { login, ok: true } => match self.ids.get(login).cloned() {
                Some((site, user)) => {
                    let at = self.now_s();
                    vec![Step::Off(Job::new(move |s| Done::Wrote {
                        what: "touch",
                        failed: usize::from(s.store.touch(&site, &user, at).is_err()),
                        saved_already: 0,
                    }))]
                }
                None => vec![],
            },
            Done::Filled { ok: false, .. } => vec![Step::Notice(FIELDS_GONE.to_owned())],
            Done::Due(Wake::Hide(serial)) => {
                if self.reveal.due(serial) {
                    vec![Step::Redraw]
                } else {
                    vec![]
                }
            }
            Done::Due(Wake::Clear(serial)) => {
                self.clip.due(serial, self.backend.board.as_mut());
                vec![]
            }
            Done::Picked(None) => {
                self.import.running = false;
                vec![]
            }
            Done::Picked(Some(path)) => {
                self.import.path = Some(path.clone());
                vec![Step::Off(Job::new(move |s| {
                    Done::Imported(import::import_csv_file(&path, s.store.as_ref()))
                }))]
            }
            Done::Trashed(went) => vec![Step::Notice(
                if went { TRASHED } else { NOT_TRASHED }.to_owned(),
            )],
        }
    }

    /// `answer` with the flag off: nothing that reaches the keychain, LocalAuthentication, a
    /// page's fill or the reveal; every secret in `done` drops here.
    fn answer_off(&mut self, done: Done) -> Vec<Step> {
        match done {
            Done::Listed(_) => {
                self.listing = false;
                vec![]
            }
            Done::Due(Wake::Hide(serial)) => {
                if self.reveal.due(serial) {
                    vec![Step::Redraw]
                } else {
                    vec![]
                }
            }
            // The clipboard is not the keychain: a copy made before the flag went off is still
            // cleared on time.
            Done::Due(Wake::Clear(serial)) => {
                self.clip.due(serial, self.backend.board.as_mut());
                vec![]
            }
            Done::Imported(_) | Done::Picked(_) => {
                self.import.running = false;
                self.import.path = None;
                vec![]
            }
            Done::Trashed(went) => vec![Step::Notice(
                if went { TRASHED } else { NOT_TRASHED }.to_owned(),
            )],
            Done::Read { .. }
            | Done::QuietRead { .. }
            | Done::Wrote { .. }
            | Done::Proved(..)
            | Done::Filled { .. } => vec![],
        }
    }

    /// The page went, or the flag went off: the password shown and the pads go.
    pub fn forget_page(&mut self) {
        self.reveal.hide();
        self.pads.clear();
    }
}

/// `vault.compared`'s params.
fn compared(hold: HoldId, same: bool) -> Value {
    json!({ "hold": hold, "same": same })
}

/// An edit: the new name gets the password (the new one, or the old one read back), then the old
/// name goes if the name changed (added first, so a failure loses nothing). The same name is
/// replaced; a new name is add-only (V-M4: a rename onto a sign-in saved already is `Duplicate`
/// and overwrites nothing, the old one kept).
fn edit(
    store: &dyn VaultStore,
    old: (&Site, &Username),
    new: (&Site, &Username),
    secret: Option<Secret>,
) -> Result<(), VaultError> {
    let secret = match secret {
        Some(s) => s,
        None => store.read(old.0, old.1)?,
    };
    let last = store
        .list()
        .ok()
        .and_then(|l| l.into_iter().find(|i| i.site == *old.0 && i.user == *old.1))
        .and_then(|i| i.last_used_s);
    let mode = if old == new {
        SaveMode::Replace
    } else {
        SaveMode::AddOnly
    };
    store.save(new.0, new.1, &secret, last, mode)?;
    drop(secret);
    if old != new {
        store.delete(old.0, old.1)?;
    }
    Ok(())
}

// ---- the GPUI driver ------------------------------------------------------------------------------

/// The keeper, shared by the browser (`Browser::with_vault`), its tasks and the Passwords page.
#[derive(Clone)]
pub struct VaultCtx(Rc<RefCell<Keeper>>);

/// The keeper as a GPUI global, for the Passwords page (set the first time an effect runs).
pub struct VaultGlobal(pub VaultCtx);

impl Global for VaultGlobal {}

impl VaultCtx {
    pub fn new(backend: VaultBackend) -> VaultCtx {
        VaultCtx(Rc::new(RefCell::new(Keeper::new(
            backend,
            Arc::new(SystemClock),
        ))))
    }

    /// The keeper of this app, if an effect has run.
    pub fn find(cx: &gpui::App) -> Option<VaultCtx> {
        cx.try_global::<VaultGlobal>().map(|g| g.0.clone())
    }

    /// Runs `f` on the keeper; `None` while it is borrowed (never across a call into the browser).
    pub fn with<R>(&self, f: impl FnOnce(&mut Keeper) -> R) -> Option<R> {
        self.0.try_borrow_mut().ok().map(|mut k| f(&mut k))
    }
}

/// Runs one vault effect (`wiring::Owed::vault`, after the call that made it).
pub fn run(effect: &Effect, ctx: &mut VaultCtx, web: &mut PageEngine, cx: &mut Context<Browser>) {
    if !cx.has_global::<VaultGlobal>() {
        cx.set_global(VaultGlobal(ctx.clone()));
    }
    let Some(steps) = ctx.with(|k| k.start(effect, web)) else {
        return;
    };
    drive(ctx, steps, cx);
}

/// **Move to Trash** under a CSV import's report: the file the last import read goes to the Trash.
/// No command carries it: the path is the app's alone (the file the person picked in the panel;
/// never a secret), so the engine has nothing to decide and no command emits
/// `Effect::VaultTrashFile`. The page's click calls this, at the click (integration ruling, P4 Task
/// I). The keeper's `VaultTrashFile` arm stays for an engine command that may come later.
pub fn trash_imported_file(cx: &mut Context<Browser>) {
    let Some(ctx) = VaultCtx::find(cx) else {
        return;
    };
    let steps = ctx.with(|k| match k.import.path.take() {
        Some(path) => vec![Step::Trash(path)],
        None => vec![],
    });
    if let Some(steps) = steps {
        drive(&ctx, steps, cx);
    }
}

/// Hands `done` to the keeper, with whether the `passwords` flag is on NOW (`b`'s state: an answer
/// can come long after its call, the flag turned off meanwhile, V-L7), and does what it says next.
fn answer(ctx: &VaultCtx, done: Done, b: &Browser, cx: &mut Context<Browser>) {
    let on = b.state().settings.flags.passwords;
    if let Some(steps) = ctx.with(|k| k.answer(done, on)) {
        drive(ctx, steps, cx);
    }
}

/// Later, on the main thread, with the browser (a task: never inside the call that asked).
fn later(cx: &mut Context<Browser>, f: impl FnOnce(&mut Browser, &mut Context<Browser>) + 'static) {
    cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
        with_weak_browser(&this, cx, f);
    })
    .detach();
}

/// Does each step.
fn drive(ctx: &VaultCtx, steps: Vec<Step>, cx: &mut Context<Browser>) {
    for step in steps {
        let ctx = ctx.clone();
        match step {
            Step::Off(job) => {
                let Some(stores) = ctx.with(|k| k.stores()) else {
                    continue;
                };
                cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
                    let done = cx
                        .background_executor()
                        .spawn(async move { job.run(&stores) })
                        .await;
                    with_weak_browser(&this, cx, |b, cx| answer(&ctx, done, b, cx));
                })
                .detach();
            }
            Step::Prove { reason, then } => {
                let Some(auth) = ctx.with(|k| Arc::clone(&k.backend.auth)) else {
                    continue;
                };
                let (tx, rx) = futures::channel::oneshot::channel();
                auth.prove(
                    &reason,
                    Box::new(move |ok| {
                        let _gone = tx.send(ok);
                    }),
                );
                cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
                    let ok = rx.await.unwrap_or(false);
                    with_weak_browser(&this, cx, |b, cx| {
                        answer(&ctx, Done::Proved(then, ok), b, cx);
                    });
                })
                .detach();
            }
            Step::Tell(id, Wire(params)) => later(cx, move |b, cx| {
                b.internal(id, params, cx);
            }),
            Step::Notice(text) => later(cx, move |b, cx| b.show_notice(Notice::info(text), cx)),
            Step::Fill {
                tab,
                site,
                user,
                secret,
                login,
            } => later(cx, move |b, cx| {
                let back = cx.to_async();
                let weak = cx.weak_entity();
                let answered = ctx.clone();
                let done: Box<dyn FnOnce(bool)> = Box::new(move |ok| {
                    back.spawn(async move |cx: &mut AsyncApp| {
                        with_weak_browser(&weak, cx, |b, cx| {
                            answer(&answered, Done::Filled { login, ok }, b, cx);
                        });
                    })
                    .detach();
                });
                let started = Holds::fill(b.wk(), tab, &site, &user, secret.as_ref(), done);
                drop(secret);
                if let Err(e) = started {
                    log(&format!("vault fill: {e}"));
                    answer(&ctx, Done::Filled { login, ok: false }, b, cx);
                }
            }),
            Step::Compare { hold, read } => later(cx, move |b, cx| {
                let same = read
                    .ok()
                    .and_then(|r| b.wk().same_as_hold(hold, &r))
                    .unwrap_or(false);
                b.internal("vault.compared", compared(hold, same), cx);
            }),
            Step::After { ms, wake } => {
                cx.spawn(async move |this: WeakEntity<Browser>, cx: &mut AsyncApp| {
                    cx.background_executor()
                        .timer(Duration::from_millis(ms))
                        .await;
                    with_weak_browser(&this, cx, |b, cx| answer(&ctx, Done::Due(wake), b, cx));
                })
                .detach();
            }
            Step::Redraw => cx.notify(),
            Step::PickCsv => {
                let back = cx.to_async();
                let weak = cx.weak_entity();
                crate::platform::sys::search_import::choose_csv(PICK_CSV, move |path| {
                    back.spawn(async move |cx: &mut AsyncApp| {
                        with_weak_browser(&weak, cx, |b, cx| {
                            answer(&ctx, Done::Picked(path), b, cx)
                        });
                    })
                    .detach();
                });
            }
            Step::Trash(path) => {
                let back = cx.to_async();
                let weak = cx.weak_entity();
                crate::platform::sys::trash::recycle(&path, move |went| {
                    back.spawn(async move |cx: &mut AsyncApp| {
                        with_weak_browser(&weak, cx, |b, cx| {
                            answer(&ctx, Done::Trashed(went), b, cx)
                        });
                    })
                    .detach();
                });
            }
        }
    }
}
