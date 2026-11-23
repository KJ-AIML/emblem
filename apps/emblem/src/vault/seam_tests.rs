//! The seams of P4 end to end (Task I): the real engine and registry, the app's `AppWeb` over the
//! testkit's `FakeWeb` (which holds the page side's passwords and records each `vault_fill`), the
//! app's `Keeper` over a `FakeVault`, a `FakeAuth` and a `FakeBoard`, and a driver that does what
//! `Browser::settle` and `vault::effects::drive` do: every vault effect the engine leaves goes to
//! the keeper, every answer the keeper gives goes back to the engine as the internal command it
//! names (`vault.indexLoaded`, `vault.compared`, `vault.imported`), with the params the keeper
//! built, so a payload one side sends and the other refuses fails here.
//!
//! No keychain, no Touch ID, no pasteboard, no window: fakes only.

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use emblem_blueprint::{Keymap, Settings};
use emblem_domain::BrowserState;
use emblem_domain::vault::{CLICK_GUARD_MS, FieldKind, Kept, PageRect, Site};
use emblem_engine::{
    Authenticator as _, Call, Effect, Engine, EngineError, Outcome, Registry, SaveMode,
    SecretBoard, VaultError, VaultStore as _, WebError, WebEvent, cmds,
};
use emblem_primitives::{ErrorCode, HoldId, LoginId, ProfileId, Secret, SiteUrl, TabId, Username};
use emblem_testkit::{
    FakeAuth, FakeBoard, FakeClock, FakeHost, FakeVault, FakeWeb, sign_in_checked, sign_in_field,
    sign_in_sent,
};
use serde_json::{Value, json};

use super::backend::VaultBackend;
use super::effects::{Done, Holds, Keeper, Step, Wire};
use crate::ui::offer_list;
use crate::wiring::{AppWeb, LaunchFacts, launch, open_profile_in, restore_params};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const PAGE: &str = "https://t4i.example/signin";
const SITE: &str = "https://t4i.example";
const USER: &str = "t4-user";
const PASS: &str = "Throwaway-Pass-1";
const NEW_USER: &str = "t4-new";
const NEW_PASS: &str = "Throwaway-Pass-2";

fn site() -> Site {
    Site::parse(SITE).unwrap()
}

fn user(name: &str) -> Username {
    Username::new(name).unwrap()
}

fn url(s: &str) -> SiteUrl {
    SiteUrl::parse(s).unwrap()
}

/// The page side as the keeper sees it: the testkit's fake, through the same trait as `WkEngine`.
impl Holds for FakeWeb {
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

/// The board, shared with the test (the keeper owns its `Box<dyn SecretBoard>`).
struct SharedBoard(Arc<Mutex<FakeBoard>>);

impl SecretBoard for SharedBoard {
    fn put(&mut self, s: &Secret) -> Result<i64, VaultError> {
        self.0.lock().unwrap().put(s)
    }
    fn change_count(&self) -> i64 {
        self.0.lock().unwrap().change_count()
    }
    fn clear_if_unchanged(&mut self, count: i64) -> bool {
        self.0.lock().unwrap().clear_if_unchanged(count)
    }
}

/// The app below the window, with the vault's fakes.
struct App {
    engine: Engine,
    web: AppWeb<FakeWeb>,
    host: FakeHost,
    clock: Arc<FakeClock>,
    keeper: Keeper,
    vault: Arc<FakeVault>,
    auth: Arc<FakeAuth>,
    board: Arc<Mutex<FakeBoard>>,
    /// Every internal command the keeper sent, with what the engine answered.
    tells: Vec<(&'static str, Result<(), ErrorCode>)>,
    notices: Vec<String>,
    /// What the CSV panel answers.
    pick: Option<PathBuf>,
}

impl App {
    fn new(state: BrowserState, auth: FakeAuth) -> App {
        let clock = Arc::new(FakeClock::new(1_700_000_000_000));
        let vault = Arc::new(FakeVault::new());
        let auth = Arc::new(auth);
        let board = Arc::new(Mutex::new(FakeBoard::new()));
        let keeper = Keeper::new(
            VaultBackend {
                store: vault.clone(),
                auth: auth.clone(),
                board: Box::new(SharedBoard(board.clone())),
                search: None,
            },
            clock.clone(),
        );
        App {
            engine: Engine::new(Registry::build(cmds::all()).unwrap(), state, clock.clone()),
            web: AppWeb::new(FakeWeb::new()),
            host: FakeHost::new(),
            clock,
            keeper,
            vault,
            auth,
            board,
            tells: Vec::new(),
            notices: Vec::new(),
            pick: None,
        }
    }

    /// A world that can fill, the flag on through `settings.set` (so the web engine is told), one
    /// sign-in saved (`USER` / `PASS` on `SITE`), and a tab on `PAGE`.
    fn on(auth: FakeAuth) -> (App, TabId) {
        let mut app = App::new(
            BrowserState {
                has_sign_in_forms: true,
                world_is_test: true,
                ..BrowserState::default()
            },
            auth,
        );
        app.ui(
            "settings.set",
            json!({ "key": "flags.passwords", "value": true }),
        )
        .unwrap();
        app.vault
            .save(
                &site(),
                &user(USER),
                &Secret::new(PASS.to_owned()),
                Some(5),
                SaveMode::AddOnly,
            )
            .unwrap();
        let tab = app.open(PAGE);
        (app, tab)
    }

    fn state(&self) -> &BrowserState {
        self.engine.snapshot()
    }

    fn exec(&mut self, id: &str, params: Value, call: Call) -> Result<Value, EngineError> {
        let out = self
            .engine
            .execute(id, params, call, &mut self.web, &mut self.host);
        self.settle();
        match out? {
            Outcome::Ready(v) => Ok(v),
            Outcome::Pending(r) => Err(EngineError::new(
                ErrorCode::Internal,
                format!("unexpected Pending({})", r.0),
            )),
        }
    }

    fn ui(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::ui())
    }

    fn press(&mut self, id: &str, params: Value) -> Result<Value, EngineError> {
        self.exec(id, params, Call::ui_with_gesture())
    }

    fn ev(&mut self, e: WebEvent) {
        self.engine
            .on_web_event(e, &mut self.web, &mut self.host)
            .unwrap();
        self.settle();
    }

    fn open(&mut self, page: &str) -> TabId {
        let out = self.ui("tab.new", json!({ "url": page })).unwrap();
        serde_json::from_value(out["id"].clone()).unwrap()
    }

    /// What `Browser::settle` does with the vault's effects, until none is left.
    fn settle(&mut self) {
        loop {
            let owed = self.web.take_owed().vault;
            if owed.is_empty() {
                return;
            }
            for effect in owed {
                let steps = self.keeper.start(&effect, &mut self.web.page);
                self.drive(steps);
            }
        }
    }

    fn answer(&mut self, done: Done) -> Vec<Step> {
        let on = self.state().settings.flags.passwords;
        self.keeper.answer(done, on)
    }

    /// What `vault::effects::drive` does with each step, at once.
    fn drive(&mut self, steps: Vec<Step>) {
        let mut queue: VecDeque<Step> = steps.into();
        while let Some(step) = queue.pop_front() {
            let next = match step {
                Step::Off(job) => {
                    let done = job.run(&self.keeper.stores());
                    self.answer(done)
                }
                Step::Prove { reason, then } => {
                    let said = Arc::new(Mutex::new(None));
                    let into = Arc::clone(&said);
                    self.auth.prove(
                        &reason,
                        Box::new(move |ok| *into.lock().unwrap() = Some(ok)),
                    );
                    let ok = said.lock().unwrap().unwrap_or(false);
                    self.answer(Done::Proved(then, ok))
                }
                Step::Tell(id, Wire(params)) => {
                    self.tell(id, params);
                    vec![]
                }
                Step::Notice(text) => {
                    self.notices.push(text);
                    vec![]
                }
                Step::Fill {
                    tab,
                    site,
                    user,
                    secret,
                    login,
                } => {
                    let wrote = Rc::new(Cell::new(None));
                    let into = Rc::clone(&wrote);
                    let started = Holds::fill(
                        &self.web.page,
                        tab,
                        &site,
                        &user,
                        secret.as_ref(),
                        Box::new(move |ok| into.set(Some(ok))),
                    );
                    drop(secret);
                    match (started, wrote.get()) {
                        (Ok(()), Some(ok)) => self.answer(Done::Filled { login, ok }),
                        (Ok(()), None) => vec![],
                        (Err(_), _) => self.answer(Done::Filled { login, ok: false }),
                    }
                }
                Step::Compare { hold, read } => {
                    let same = read
                        .ok()
                        .and_then(|r| self.web.page.same_as_hold(hold, &r))
                        .unwrap_or(false);
                    self.tell("vault.compared", json!({ "hold": hold, "same": same }));
                    vec![]
                }
                Step::After { .. } | Step::Redraw => vec![],
                Step::PickCsv => {
                    let picked = self.pick.take();
                    self.answer(Done::Picked(picked))
                }
                Step::Trash(_) => self.answer(Done::Trashed(true)),
            };
            queue.extend(next);
        }
    }

    /// An internal command, as `Browser::internal` sends it; the answer is kept for the test.
    fn tell(&mut self, id: &'static str, params: Value) {
        let out = self
            .engine
            .execute(id, params, Call::internal(), &mut self.web, &mut self.host);
        self.tells.push((id, out.map(|_| ()).map_err(|e| e.code)));
    }

    fn told(&self, id: &str) -> usize {
        self.tells.iter().filter(|(t, _)| *t == id).count()
    }

    /// Every internal command the keeper sent was taken by the engine.
    fn all_tells_taken(&self) {
        for (id, out) in &self.tells {
            assert_eq!(*out, Ok(()), "{id}");
        }
    }

    fn index(&self) -> Vec<Kept> {
        self.state().vault.index.clone().unwrap_or_default()
    }

    fn login_of(&self, name: &str) -> LoginId {
        self.index()
            .iter()
            .find(|k| k.site == site() && k.user.as_str() == name)
            .map(|k| k.id)
            .expect("the login is in the index")
    }

    fn board_holds(&self) -> Option<String> {
        self.board.lock().unwrap().contents().map(str::to_owned)
    }
}

// ---- offer, fill, touch ---------------------------------------------------------------------------

#[test]
fn a_field_of_a_saved_site_loads_the_index_offers_and_a_gesture_fills_and_touches() {
    let (mut app, tab) = App::on(FakeAuth::deny());
    assert!(
        app.web
            .page
            .applied
            .contains(&Effect::SetFormsEnabled { on: true }),
        "settings.set told the web engine"
    );
    assert!(app.state().vault.index.is_none());
    app.ev(sign_in_field(tab, url(PAGE), FieldKind::Password, true));
    // `vault.load`'s effect reached the keeper, which answered `vault.indexLoaded {entries}`.
    assert_eq!(app.vault.calls().list, 1);
    assert_eq!(app.told("vault.indexLoaded"), 1);
    app.all_tells_taken();
    let id = app.login_of(USER);
    let offer = app
        .state()
        .vault
        .offer
        .clone()
        .expect("the waiting field got its offer");
    assert_eq!(offer.tab, tab);
    assert_eq!(offer.offers.exact, vec![id]);
    let rows = offer_list::rows(&offer, &app.index());
    assert_eq!(rows.exact.len(), 1);
    assert_eq!(rows.exact[0].name, USER);

    app.clock.advance(CLICK_GUARD_MS);
    let before = app.vault.calls();
    app.press("vault.fill", json!({ "login": id })).unwrap();
    let fills = app.web.page.fills.borrow();
    assert_eq!(fills.len(), 1, "the page side's vault_fill ran once");
    assert_eq!(fills[0].tab, tab);
    assert_eq!(fills[0].site, site());
    assert_eq!(fills[0].user, user(USER));
    assert_eq!(fills[0].secret.as_ref().map(Secret::expose), Some(PASS));
    drop(fills);
    let after = app.vault.calls();
    assert_eq!(after.read, before.read + 1);
    assert_eq!(
        after.touch,
        before.touch + 1,
        "a fill that wrote touches the item"
    );
    assert_eq!(
        app.vault.last_used_of(&site(), &user(USER)),
        Some(1_700_000_000 + CLICK_GUARD_MS / 1000)
    );
    // The touch is a write: the index is read again (decision 15), and the id stays.
    assert_eq!(after.list, before.list + 1);
    assert_eq!(app.login_of(USER), id);
    app.all_tells_taken();
    assert!(app.auth.calls() == 0, "a fill never asks the person");
}

#[test]
fn a_fill_the_page_could_not_write_does_not_touch() {
    let (mut app, tab) = App::on(FakeAuth::deny());
    app.ev(sign_in_field(tab, url(PAGE), FieldKind::Password, true));
    let id = app.login_of(USER);
    app.web.page.fill_writes = false;
    app.clock.advance(CLICK_GUARD_MS);
    app.press("vault.fill", json!({ "login": id })).unwrap();
    assert_eq!(app.web.page.fills.borrow().len(), 1);
    assert_eq!(app.vault.calls().touch, 0);
    assert_eq!(app.notices, [super::effects::FIELDS_GONE]);
}

// ---- sign in, check, prompt, save -----------------------------------------------------------------

/// A sign-in sent from `tab` as `name` with `password` held as `hold`, the page moved on, and the
/// page side's check answered "no password box" (it worked).
fn sign_in(app: &mut App, tab: TabId, name: &str, password: &str, hold: u64) {
    app.web
        .page
        .holds
        .insert(HoldId(hold), Secret::new(password.to_owned()));
    app.ev(sign_in_sent(tab, url(PAGE), user(name), HoldId(hold)));
    let from = app.web.page.applied.len();
    for e in [
        WebEvent::Committed {
            tab,
            url: url("https://t4i.example/home"),
        },
        WebEvent::LoadFinished { tab },
    ] {
        app.ev(e);
    }
    // The check is the page side's: it reached the fake web engine, never the keeper.
    assert!(
        app.web.page.applied[from..]
            .iter()
            .any(|e| matches!(e, Effect::VaultCheckSignIn { hold: h, .. } if *h == HoldId(hold))),
        "VaultCheckSignIn went to the web engine: {:?}",
        &app.web.page.applied[from..]
    );
    app.ev(sign_in_checked(tab, HoldId(hold), false));
}

#[test]
fn a_new_sign_in_is_checked_prompted_and_saved_with_the_held_password_and_the_hold_goes() {
    let (mut app, tab) = App::on(FakeAuth::deny());
    sign_in(&mut app, tab, NEW_USER, NEW_PASS, 7);
    let prompt = app.state().vault.prompt.clone().expect("a save prompt");
    assert_eq!(prompt.hold, HoldId(7));
    assert_eq!(prompt.update_of, None);
    let saves = app.vault.calls().save;
    app.press("vault.answerPrompt", json!({ "answer": "save" }))
        .unwrap();
    assert_eq!(app.vault.calls().save, saves + 1);
    assert_eq!(
        app.vault.password_of(&site(), &user(NEW_USER)).as_deref(),
        Some(NEW_PASS),
        "saved with the held password"
    );
    assert!(app.web.page.holds.is_empty(), "the hold was dropped");
    assert!(app.web.page.dropped_holds.contains(&HoldId(7)));
    assert!(app.state().vault.prompt.is_none());
    // The save is a write: the index was read again and has the new sign-in.
    app.login_of(NEW_USER);
    app.all_tells_taken();
    assert_eq!(app.auth.calls(), 0, "a save never asks the person");
}

#[test]
fn the_same_password_again_compares_quietly_and_gives_no_prompt() {
    let (mut app, tab) = App::on(FakeAuth::deny());
    app.ui("vault.load", json!({})).unwrap();
    sign_in(&mut app, tab, USER, PASS, 8);
    assert_eq!(app.vault.calls().read_quiet, 1, "VaultCompare read quietly");
    assert_eq!(app.vault.calls().read, 0);
    assert_eq!(app.told("vault.compared"), 1);
    app.all_tells_taken();
    assert!(app.state().vault.prompt.is_none());
    assert!(
        !app.web.page.holds.contains_key(&HoldId(8)),
        "the hold was dropped"
    );

    // Another password for the same name: compared, then "Update password?", saved over it.
    sign_in(&mut app, tab, USER, NEW_PASS, 9);
    assert_eq!(app.told("vault.compared"), 2);
    let id = app.login_of(USER);
    assert_eq!(
        app.state().vault.prompt.as_ref().and_then(|p| p.update_of),
        Some(id)
    );
    app.press("vault.answerPrompt", json!({ "answer": "save" }))
        .unwrap();
    assert_eq!(
        app.vault.password_of(&site(), &user(USER)).as_deref(),
        Some(NEW_PASS)
    );
    assert_eq!(app.login_of(USER), id, "the id is stable across the reload");
    app.all_tells_taken();
}

// ---- reveal, copy (R3) ----------------------------------------------------------------------------

#[test]
fn reveal_and_copy_ask_first_and_a_deny_reads_nothing() {
    let (mut app, _) = App::on(FakeAuth::deny());
    app.ui("vault.load", json!({})).unwrap();
    let id = app.login_of(USER);
    app.press("vault.reveal", json!({ "login": id })).unwrap();
    app.press("vault.copyPassword", json!({ "login": id }))
        .unwrap();
    assert_eq!(app.auth.calls(), 2);
    assert_eq!(app.vault.calls().read, 0, "a deny reads nothing");
    assert!(app.keeper.reveal.shown_for(id).is_none());
    assert!(app.board_holds().is_none());

    let (mut app, _) = App::on(FakeAuth::allow());
    app.ui("vault.load", json!({})).unwrap();
    let id = app.login_of(USER);
    app.press("vault.reveal", json!({ "login": id })).unwrap();
    assert_eq!((app.auth.calls(), app.vault.calls().read), (1, 1));
    assert_eq!(app.keeper.reveal.shown_for(id), Some(PASS));
    app.press("vault.copyPassword", json!({ "login": id }))
        .unwrap();
    assert_eq!((app.auth.calls(), app.vault.calls().read), (2, 2));
    assert_eq!(app.board_holds().as_deref(), Some(PASS));
}

// ---- edit, delete, import: each reloads the index (decision 15) --------------------------------

#[test]
fn edit_delete_and_import_each_reload_the_index() {
    let (mut app, _) = App::on(FakeAuth::deny());
    app.ui("vault.load", json!({})).unwrap();
    let id = app.login_of(USER);

    app.press("vault.edit", json!({ "login": id, "user": NEW_USER }))
        .unwrap();
    assert_eq!(
        app.vault.password_of(&site(), &user(NEW_USER)).as_deref(),
        Some(PASS)
    );
    assert!(app.vault.password_of(&site(), &user(USER)).is_none());
    let renamed = app.login_of(NEW_USER);

    app.press("vault.delete", json!({ "logins": [renamed] }))
        .unwrap();
    assert!(app.vault.is_empty());
    assert!(app.index().is_empty(), "the index followed the delete");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t4i-export.csv");
    std::fs::write(
        &path,
        format!("name,url,username,password\nt4i,{SITE},{USER},{PASS}\n"),
    )
    .unwrap();
    app.pick = Some(path.clone());
    app.press("vault.import", json!({ "source": "csv" }))
        .unwrap();
    assert_eq!(app.told("vault.imported"), 1);
    let report = app.state().vault.last_import.clone().expect("the report");
    assert_eq!(report.added, 1);
    assert!(report.plaintext_file);
    app.login_of(USER);
    // The path stays app-side for Move to Trash (`trash_imported_file`); no command carries it.
    assert_eq!(app.keeper.import.path.as_deref(), Some(path.as_path()));
    app.all_tells_taken();
}

// ---- the probe and the overlay --------------------------------------------------------------------

#[test]
fn the_probes_offer_rect_is_the_field_the_overlay_hangs_under() {
    let (mut app, tab) = App::on(FakeAuth::deny());
    let field = PageRect {
        x: 20.0,
        y: 100.0,
        w: 240.0,
        h: 28.0,
    };
    app.ev(sign_in_field(tab, url(PAGE), FieldKind::Password, true));
    let probe = app.exec("window.probe", json!({}), Call::script()).unwrap();
    let rect: PageRect = serde_json::from_value(probe["vault"]["offerRect"].clone()).unwrap();
    let offer = app.state().vault.offer.clone().unwrap();
    assert_eq!(rect, offer.rect, "the probe shows OfferShown.rect");
    assert_eq!(rect, field);
    // The overlay is placed from the page slot (points of the window) and that rect: a drive adds
    // the slot's origin to the probe's rect, and the list is GAP under the field, left-aligned.
    let slot = offer_list::Frame {
        x: 220.0,
        y: 52.0,
        w: 1000.0,
        h: 700.0,
    };
    let height = offer_list::rows(&offer, &app.index()).height();
    let placed = offer_list::place(slot, rect, height).unwrap();
    assert_eq!(placed.x, slot.x + rect.x);
    assert_eq!(placed.y, slot.y + rect.y + rect.h + offer_list::GAP);
    assert_eq!(placed.w, rect.w.clamp(offer_list::MIN_W, offer_list::MAX_W));
    assert_eq!(placed.h, height);
    assert!(!probe.to_string().contains(USER));
}

/// Integrator (Task I): the window adds the page slot's origin and the save prompt's buttons to a
/// test world's probe, so a drive can click a row (slot + `offerRect`) or a button. A real world's
/// probe has no `vault` at all, and the window adds nothing to it.
#[test]
fn the_probe_adds_the_slot_in_a_test_world_and_nothing_in_a_real_one() {
    use crate::ui::save_prompt::add_ui;
    let slot = offer_list::Frame {
        x: 220.0,
        y: 52.0,
        w: 1000.0,
        h: 700.0,
    };
    let bar = crate::ui::save_prompt::place(slot, crate::ui::save_prompt::BAR_H).unwrap();
    let save = offer_list::Frame {
        x: 700.0,
        y: 10.0,
        w: 50.0,
        h: 24.0,
    };
    // A test world: the engine's `vault` gets the slot, the bar and the buttons in window points.
    let (mut test, tab) = App::on(FakeAuth::deny());
    test.ev(sign_in_field(tab, url(PAGE), FieldKind::Password, true));
    let probe = test
        .exec("window.probe", json!({}), Call::script())
        .unwrap();
    let probe = add_ui(probe, Some(slot), Some(bar), [Some(save), None, None]);
    assert_eq!(
        probe["vault"]["slot"],
        json!({ "x": 220.0, "y": 52.0, "w": 1000.0, "h": 700.0 })
    );
    assert_eq!(probe["vault"]["promptRect"]["y"], json!(52.0));
    assert_eq!(
        probe["vault"]["promptButtons"]["save"],
        json!({ "x": 920.0, "y": 62.0, "w": 50.0, "h": 24.0 })
    );
    assert!(probe["vault"]["promptButtons"].get("notNow").is_none());
    assert!(!probe.to_string().contains(USER));

    // A real world: the same sign-in field and offer, but no vault fact in the probe, before and
    // after the window's part.
    let mut real = App::new(
        BrowserState {
            has_sign_in_forms: true,
            world_is_test: false,
            ..BrowserState::default()
        },
        FakeAuth::deny(),
    );
    real.ui(
        "settings.set",
        json!({ "key": "flags.passwords", "value": true }),
    )
    .unwrap();
    let tab = real.open(PAGE);
    real.ev(sign_in_field(tab, url(PAGE), FieldKind::Password, true));
    let probe = real
        .exec("window.probe", json!({}), Call::script())
        .unwrap();
    assert!(probe.get("vault").is_none(), "{probe}");
    let added = add_ui(probe.clone(), Some(slot), Some(bar), [Some(save); 3]);
    assert_eq!(
        added, probe,
        "the window adds nothing to a real world's probe"
    );
    for word in ["vault", "slot", "promptRect", "promptButtons", "offer"] {
        assert!(!added.to_string().contains(word), "{word} in {added}");
    }
}

// ---- the menu and the page ----------------------------------------------------------------------

#[test]
fn passwords_alt_cmd_l_opens_the_page_and_scripts_cannot_read_it() {
    let keymap = Keymap::default();
    let binding = keymap
        .bindings()
        .iter()
        .find(|b| b.accel == "cmd-alt-l")
        .expect("⌥⌘L is bound");
    assert_eq!(binding.id, "page.open");
    let params: Value = serde_json::from_str(binding.params.unwrap()).unwrap();
    assert_eq!(params, json!({ "page": "passwords" }));

    let (mut app, _) = App::on(FakeAuth::allow());
    app.ui(binding.id, params).unwrap();
    let tab = app.state().strip.selected_tab().unwrap();
    let id = tab.id;
    assert_eq!(
        tab.url.as_ref().map(SiteUrl::as_str),
        Some("emblem://passwords")
    );
    for (cmd, params) in [
        ("page.text", json!({ "id": id })),
        ("page.screenshot", json!({ "id": id, "name": "t4i.png" })),
    ] {
        let refused = app.exec(cmd, params, Call::script());
        assert_eq!(
            refused.err().map(|e| e.code),
            Some(ErrorCode::Unavailable),
            "{cmd}"
        );
    }
    assert_eq!(app.vault.calls().read, 0);
    assert_eq!(app.auth.calls(), 0);
}

// ---- the flag off: nothing at all (R6) ------------------------------------------------------------

#[test]
fn with_the_flag_off_a_whole_launch_and_browse_calls_no_fake() {
    let dir = tempfile::tempdir().unwrap();
    let clock: Arc<dyn emblem_primitives::Clock + Send + Sync> =
        Arc::new(FakeClock::new(1_700_000_000_000));
    let profile = open_profile_in(dir.path().to_path_buf(), clock.as_ref()).unwrap();
    let booted = launch(
        profile,
        LaunchFacts {
            world_is_test: true,
            has_sign_in_forms: true,
            ..LaunchFacts::default()
        },
    );
    assert!(!booted.state.settings.flags.passwords);
    let mut app = App::new(booted.state, FakeAuth::allow());
    app.exec(
        "session.restore",
        restore_params(booted.session.as_ref()),
        Call::internal(),
    )
    .unwrap();
    let tab = app.open(PAGE);
    for e in [
        WebEvent::Committed {
            tab,
            url: url(PAGE),
        },
        WebEvent::LoadFinished { tab },
        WebEvent::Title {
            tab,
            title: "Sign in".to_owned(),
        },
        // A page that posts anyway (the script is not there with the flag off).
        sign_in_field(tab, url(PAGE), FieldKind::Password, true),
        sign_in_sent(tab, url(PAGE), user(USER), HoldId(1)),
        sign_in_checked(tab, HoldId(1), false),
    ] {
        let _ = app.engine.on_web_event(e, &mut app.web, &mut app.host);
        app.settle();
    }
    let _ = app.ui("tab.navigate", json!({ "url": "https://t4i.example/home" }));
    let _ = app.ui("page.open", json!({ "page": "passwords" }));
    let _ = app.ui("vault.load", json!({}));
    for (id, params) in [
        ("vault.fill", json!({ "login": 1 })),
        ("vault.answerPrompt", json!({ "answer": "save" })),
        ("vault.reveal", json!({ "login": 1 })),
        ("vault.copyPassword", json!({ "login": 1 })),
        ("vault.copyUsername", json!({ "login": 1 })),
        ("vault.edit", json!({ "login": 1, "user": NEW_USER })),
        ("vault.delete", json!({ "logins": [1] })),
        ("vault.import", json!({ "source": "csv" })),
        ("vault.import", json!({ "source": "search" })),
    ] {
        let _ = app.press(id, params);
    }
    assert_eq!(app.vault.calls().total(), 0, "no keychain call");
    assert_eq!(app.auth.calls(), 0, "no Touch ID");
    assert!(app.board_holds().is_none());
    assert_eq!(app.board.lock().unwrap().change_count(), 0, "no pasteboard");
    assert!(app.web.page.fills.borrow().is_empty());
    assert!(app.tells.is_empty() && app.notices.is_empty());
    assert!(!app.web.page.forms_on());
    assert!(!app.web.page.applied.iter().any(|e| matches!(
        e,
        Effect::SetFormsEnabled { on: true } | Effect::VaultCheckSignIn { .. }
    )));
    assert!(app.state().vault.index.is_none() && app.state().vault.offer.is_none());
}

// ---- a profile switch follows the flag (Task I seam 3) -------------------------------------------

/// A world launched from a temp folder (as `main` does), with `passwords` as asked and, when it is
/// off, an index left in the state (what a switch must drop).
struct Switching {
    _dir: tempfile::TempDir,
    engine: Engine,
    web: AppWeb<FakeWeb>,
    host: crate::wiring::AppHost,
    clock: Arc<dyn emblem_primitives::Clock + Send + Sync>,
}

impl Switching {
    fn launch(passwords: bool) -> Res<Switching> {
        let dir = tempfile::tempdir()?;
        let clock: Arc<dyn emblem_primitives::Clock + Send + Sync> =
            Arc::new(FakeClock::new(1_700_000_000_000));
        let profile = open_profile_in(dir.path().to_path_buf(), clock.as_ref())
            .map_err(|e| format!("{e:?}"))?;
        let booted = launch(
            profile,
            LaunchFacts {
                world_is_test: true,
                has_sign_in_forms: true,
                ..LaunchFacts::default()
            },
        );
        let mut settings: Settings = booted.state.settings.clone();
        settings.flags.passwords = passwords;
        settings.flags.spaces = true;
        let mut state = BrowserState {
            settings,
            ..booted.state
        };
        state.vault.index = Some(vec![Kept {
            id: LoginId(1),
            site: site(),
            user: user(USER),
            last_used_s: None,
        }]);
        let mut s = Switching {
            _dir: dir,
            engine: Engine::new(Registry::build(cmds::all())?, state, clock.clone()),
            web: AppWeb::new(FakeWeb::new()),
            host: booted.host,
            clock,
        };
        s.engine.execute(
            "session.restore",
            restore_params(booted.session.as_ref()),
            Call::internal(),
            &mut s.web,
            &mut s.host,
        )?;
        Ok(s)
    }

    /// `profile.new` (which switches to it), then what `Browser::settle` does with the switch.
    fn new_profile(&mut self) -> Res<crate::wiring::SwitchReport> {
        self.engine.execute(
            "profile.new",
            json!({ "name": "Work" }),
            Call::ui(),
            &mut self.web,
            &mut self.host,
        )?;
        let ops = self.web.take_owed().profile_ops;
        let mut reports = crate::wiring::apply_profile_ops(
            &mut self.engine,
            &mut self.web,
            &mut self.host,
            ops,
            &self.clock,
        );
        assert_eq!(reports.len(), 1);
        Ok(reports.remove(0))
    }

    fn forms_effects(&self, from: usize) -> Vec<bool> {
        self.web.page.applied[from..]
            .iter()
            .filter_map(|e| match e {
                Effect::SetFormsEnabled { on } => Some(*on),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_profile_switch_tells_the_web_engine_the_flag_and_off_drops_the_vault_state() -> Res<()> {
    let mut on = Switching::launch(true)?;
    let from = on.web.page.applied.len();
    let report = on.new_profile()?;
    assert_eq!(
        on.engine.snapshot().profiles.current(),
        &ProfileId::parse("p2")?
    );
    assert!(report.forms_on);
    assert_eq!(on.forms_effects(from), [true]);
    assert!(
        on.engine.snapshot().vault.index.is_some(),
        "one vault per world: the index stays"
    );
    on.host.shutdown();

    let mut off = Switching::launch(false)?;
    assert!(off.engine.snapshot().vault.index.is_some());
    let from = off.web.page.applied.len();
    let report = off.new_profile()?;
    assert!(!report.forms_on, "the app drops the pads and the reveal");
    assert_eq!(off.forms_effects(from), [false]);
    let vault = &off.engine.snapshot().vault;
    assert!(vault.index.is_none(), "VaultOff: the index went");
    assert!(vault.offer.is_none() && vault.prompt.is_none());
    off.host.shutdown();
    Ok(())
}

// ---- P4 F-vault (V-M4, V-L8) -----------------------------------------------------------------------

/// V-M4: Add… while the index is not loaded (a slow or failed first list) cannot overwrite the
/// saved password: the engine's own check cannot see it, the add-only write can.
#[test]
fn add_with_the_index_unloaded_cannot_overwrite() {
    let (mut app, _) = App::on(FakeAuth::deny());
    assert!(app.state().vault.index.is_none(), "not loaded");
    let pad = app
        .keeper
        .pads
        .put(Secret::new("Throwaway-Pass-9".to_owned()));
    app.press(
        "vault.add",
        json!({ "site": SITE, "user": USER, "pad": pad }),
    )
    .unwrap();
    assert_eq!(
        app.vault.password_of(&site(), &user(USER)).as_deref(),
        Some(PASS),
        "the saved password is kept"
    );
    assert_eq!(app.vault.last_used_of(&site(), &user(USER)), Some(5));
    assert_eq!(app.notices, vec![super::effects::SAVED_ALREADY.to_owned()]);
    // The index followed (the write lists again), and a new sign-in still adds.
    assert_eq!(app.index().len(), 1);
    let pad = app
        .keeper
        .pads
        .put(Secret::new("Throwaway-Pass-2".to_owned()));
    app.press(
        "vault.add",
        json!({ "site": SITE, "user": NEW_USER, "pad": pad }),
    )
    .unwrap();
    assert_eq!(
        app.vault.password_of(&site(), &user(NEW_USER)).as_deref(),
        Some("Throwaway-Pass-2")
    );
    app.all_tells_taken();
}

/// V-L8: a failed first list (a locked keychain, its unlock cancelled) is not the end: the next
/// need (the field left and focused again, or the Passwords page's Try Again) lists again.
#[test]
fn a_failed_first_list_is_tried_again_on_the_next_need() {
    let (mut app, _) = App::on(FakeAuth::deny());
    app.vault.fail_with(Some(VaultError::WouldPrompt));
    app.ui("vault.load", json!({})).unwrap();
    assert!(app.state().vault.index.is_none());
    assert!(app.keeper.list_failed());
    app.vault.fail_with(None);
    app.ui("vault.load", json!({})).unwrap();
    assert!(!app.keeper.list_failed());
    assert_eq!(app.index().len(), 1, "loaded on the next need");
    app.all_tells_taken();
}
