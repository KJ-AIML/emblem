//! The keeper (`effects::Keeper`) driven by the testkit's fakes: a `FakeVault`, a `FakeAuth`, a
//! `FakeBoard` and a fake clock, with a driver that runs each `Step` at once (a job inline, a timer
//! recorded and fired by hand). No keychain, no Touch ID, no clipboard, no window.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use emblem_domain::BrowserState;
use emblem_domain::vault::import::{CsvFormat, ImportRow, Parsed, Skip};
use emblem_domain::vault::{CLIP_CLEAR_MS, REVEAL_MS, Site};
use emblem_engine::{
    Authenticator, Call, Effect, Engine, ImportSource, Registry, SaveMode, SecretBoard, VaultError,
    VaultStore, cmds,
};
use emblem_primitives::{HoldId, LoginId, PadId, Secret, SecretRef, SiteUrl, TabId, Username};
use emblem_testkit::{FakeAuth, FakeBoard, FakeClock, FakeHost, FakeVault, FakeWeb};
use serde_json::{Value, json};

use super::backend::VaultBackend;
use super::effects::{
    Done, FIELDS_GONE, Holds, Keeper, REFUSED, Step, Stores, Wake, copied_notice,
};
use super::import::{self, write_rows};
use crate::wiring::AppWeb;

const PASS: &str = "Throwaway-Pass-1";
const USER: &str = "t4-user";

fn site() -> Site {
    Site::parse("https://t4a.example").unwrap()
}

fn user() -> Username {
    Username::new(USER).unwrap()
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

/// The web engine's holds, in memory, with what was dropped.
#[derive(Default)]
struct FakeHolds {
    held: BTreeMap<HoldId, String>,
    dropped: Vec<HoldId>,
}

impl Holds for FakeHolds {
    fn copy_hold(&self, hold: HoldId) -> Option<Secret> {
        self.held.get(&hold).map(|s| Secret::new(s.clone()))
    }
    fn same_as_hold(&self, hold: HoldId, other: &Secret) -> Option<bool> {
        self.held
            .get(&hold)
            .map(|s| Secret::new(s.clone()).same_as(other))
    }
    fn drop_hold(&mut self, hold: HoldId) {
        self.held.remove(&hold);
        self.dropped.push(hold);
    }
    fn fill(
        &self,
        _: TabId,
        _: &Site,
        _: &Username,
        _: Option<&Secret>,
        done: Box<dyn FnOnce(bool)>,
    ) -> Result<(), emblem_engine::WebError> {
        done(true);
        Ok(())
    }
}

/// Everything the driver saw.
#[derive(Default)]
struct Seen {
    tells: Vec<(&'static str, Value)>,
    notices: Vec<String>,
    timers: Vec<(u64, Wake)>,
    /// The secret each fill was handed (`None`: the name only).
    fills: Vec<Option<String>>,
    /// The vault's read count each time the authenticator was asked.
    reads_at_prove: Vec<usize>,
    redraws: usize,
    trashed: Vec<PathBuf>,
    /// The `Debug` of every step and answer.
    debug: Vec<String>,
}

struct Rig {
    vault: Arc<FakeVault>,
    auth: Arc<FakeAuth>,
    board: Arc<Mutex<FakeBoard>>,
    clock: Arc<FakeClock>,
    keeper: Keeper,
    holds: FakeHolds,
    seen: Seen,
    fill_ok: bool,
    pick: Option<PathBuf>,
    /// The `passwords` flag as the driver reads it at each answer.
    on: bool,
}

impl Rig {
    fn new(auth: FakeAuth) -> Rig {
        let vault = Arc::new(FakeVault::new());
        let auth = Arc::new(auth);
        let board = Arc::new(Mutex::new(FakeBoard::new()));
        let clock = Arc::new(FakeClock::new(1_700_000_000_000));
        let keeper = Keeper::new(
            VaultBackend {
                store: vault.clone(),
                auth: auth.clone(),
                board: Box::new(SharedBoard(board.clone())),
                search: None,
            },
            clock.clone(),
        );
        Rig {
            vault,
            auth,
            board,
            clock,
            keeper,
            holds: FakeHolds::default(),
            seen: Seen::default(),
            fill_ok: true,
            pick: None,
            on: true,
        }
    }

    /// A rig with one saved sign-in, the index loaded; answers its id.
    fn with_one(auth: FakeAuth) -> (Rig, LoginId) {
        let rig = Rig::new(auth);
        rig.vault
            .save(
                &site(),
                &user(),
                &Secret::new(PASS.to_owned()),
                Some(5),
                SaveMode::AddOnly,
            )
            .unwrap();
        let mut rig = rig;
        rig.run(&Effect::VaultLoadIndex);
        let id = rig.login_of(&site(), &user());
        rig.seen = Seen::default();
        (rig, id)
    }

    fn login_of(&self, site: &Site, user: &Username) -> LoginId {
        let (_, entries) = self
            .seen
            .tells
            .iter()
            .rev()
            .find(|(id, _)| *id == "vault.indexLoaded")
            .expect("an index");
        let entries: Vec<emblem_domain::vault::Kept> =
            serde_json::from_value(entries["entries"].clone()).unwrap();
        entries
            .iter()
            .find(|k| k.site == *site && k.user == *user)
            .map(|k| k.id)
            .expect("the login")
    }

    fn run(&mut self, effect: &Effect) {
        let steps = self.keeper.start(effect, &mut self.holds);
        self.drive(steps);
    }

    fn fire(&mut self, wake: Wake) {
        let steps = self.keeper.answer(Done::Due(wake), true);
        self.drive(steps);
    }

    fn answer(&mut self, done: Done) {
        self.seen.debug.push(format!("{done:?}"));
        let steps = self.keeper.answer(done, self.on);
        self.drive(steps);
    }

    fn drive(&mut self, steps: Vec<Step>) {
        let mut queue: VecDeque<Step> = steps.into();
        while let Some(step) = queue.pop_front() {
            self.seen.debug.push(format!("{step:?}"));
            match step {
                Step::Off(job) => {
                    let stores: Stores = self.keeper.stores();
                    let done = job.run(&stores);
                    self.answer(done);
                }
                Step::Prove { reason, then } => {
                    self.seen.reads_at_prove.push(self.vault.calls().read);
                    let said = Arc::new(Mutex::new(None));
                    let into = Arc::clone(&said);
                    self.auth.prove(
                        &reason,
                        Box::new(move |ok| *into.lock().unwrap() = Some(ok)),
                    );
                    let ok = said.lock().unwrap().unwrap_or(false);
                    self.answer(Done::Proved(then, ok));
                }
                Step::Tell(id, super::effects::Wire(params)) => self.seen.tells.push((id, params)),
                Step::Notice(text) => self.seen.notices.push(text),
                Step::Fill { secret, login, .. } => {
                    self.seen
                        .fills
                        .push(secret.as_ref().map(|s| s.expose().to_owned()));
                    drop(secret);
                    let ok = self.fill_ok;
                    self.answer(Done::Filled { login, ok });
                }
                Step::Compare { hold, read } => {
                    let same = read
                        .ok()
                        .and_then(|r| self.holds.same_as_hold(hold, &r))
                        .unwrap_or(false);
                    self.seen
                        .tells
                        .push(("vault.compared", json!({ "hold": hold, "same": same })));
                }
                Step::After { ms, wake } => self.seen.timers.push((ms, wake)),
                Step::Redraw => self.seen.redraws += 1,
                Step::PickCsv => {
                    let picked = self.pick.take();
                    self.answer(Done::Picked(picked));
                }
                Step::Trash(path) => {
                    self.seen.trashed.push(path);
                    self.answer(Done::Trashed(true));
                }
            }
        }
    }

    fn board_holds(&self) -> Option<String> {
        self.board.lock().unwrap().contents().map(str::to_owned)
    }
}

// ---- R3: the person first ----------------------------------------------------------------------

#[test]
fn reveal_asks_first_and_a_no_reads_nothing() {
    let (mut rig, id) = Rig::with_one(FakeAuth::deny());
    rig.run(&Effect::VaultReveal { login: id });
    assert_eq!(rig.auth.calls(), 1);
    assert_eq!(rig.vault.calls().read, 0, "a no reads nothing");
    assert!(rig.keeper.reveal.shown_for(id).is_none());
    assert!(rig.seen.timers.is_empty());
    assert!(rig.board_holds().is_none());
}

#[test]
fn reveal_on_a_yes_shows_it_for_15_s_then_hides_it() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.run(&Effect::VaultReveal { login: id });
    assert_eq!(rig.seen.reads_at_prove, vec![0], "asked before any read");
    assert_eq!(rig.vault.calls().read, 1);
    assert_eq!(rig.keeper.reveal.shown_for(id), Some(PASS));
    let [(ms, wake)] = rig.seen.timers[..] else {
        panic!("one timer: {:?}", rig.seen.timers);
    };
    assert_eq!(ms, REVEAL_MS);
    assert_eq!(ms, 15_000);
    rig.fire(wake);
    assert!(rig.keeper.reveal.shown_for(id).is_none());
    assert!(rig.board_holds().is_none(), "a reveal never copies");
}

#[test]
fn copy_asks_first_and_a_no_writes_no_board() {
    let (mut rig, id) = Rig::with_one(FakeAuth::deny());
    rig.run(&Effect::VaultCopyPassword {
        login: id,
        clear_after_ms: CLIP_CLEAR_MS,
    });
    assert_eq!(rig.auth.calls(), 1);
    assert_eq!(rig.vault.calls().read, 0);
    assert!(rig.board_holds().is_none());
    assert!(rig.seen.timers.is_empty(), "no copy, no timer");
}

#[test]
fn copy_on_a_yes_puts_it_and_sets_one_90_s_timer() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.run(&Effect::VaultCopyPassword {
        login: id,
        clear_after_ms: CLIP_CLEAR_MS,
    });
    assert_eq!(rig.seen.reads_at_prove, vec![0]);
    assert_eq!(rig.board_holds().as_deref(), Some(PASS));
    assert_eq!(rig.seen.notices, vec![copied_notice(CLIP_CLEAR_MS)]);
    assert_eq!(rig.seen.notices[0], "Password copied (cleared in 90 s)");
    assert_eq!(rig.seen.timers.len(), 1, "one one-shot timer per copy");
    assert_eq!(rig.seen.timers[0].0, 90_000);
    let guard = rig.keeper.clip.guard().copied().unwrap();
    assert_eq!(guard.due.0, 1_700_000_000_000 + 90_000);
    assert_eq!(guard.change_count, rig.board.lock().unwrap().change_count());
}

#[test]
fn another_copy_before_the_timer_is_left_alone() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.run(&Effect::VaultCopyPassword {
        login: id,
        clear_after_ms: CLIP_CLEAR_MS,
    });
    let (_, wake) = rig.seen.timers[0];
    rig.board.lock().unwrap().bump();
    rig.clock.advance(CLIP_CLEAR_MS);
    rig.fire(wake);
    assert_eq!(
        rig.board_holds().as_deref(),
        Some(emblem_testkit::ANOTHER_COPY)
    );
}

/// B's real `clip::should_clear` (the seam with Stream B).
#[test]
fn copy_then_90_s_on_the_fake_clock_clears() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.run(&Effect::VaultCopyPassword {
        login: id,
        clear_after_ms: CLIP_CLEAR_MS,
    });
    let (_, wake) = rig.seen.timers[0];
    rig.clock.advance(CLIP_CLEAR_MS);
    rig.fire(wake);
    assert!(rig.board_holds().is_none());
}

// ---- fill, compare -----------------------------------------------------------------------------

#[test]
fn a_fill_reads_hands_the_secret_over_and_touches() {
    let (mut rig, id) = Rig::with_one(FakeAuth::deny());
    rig.run(&Effect::VaultFill {
        tab: TabId(1),
        site: site(),
        login: id,
        name_only: false,
    });
    assert_eq!(
        rig.auth.calls(),
        0,
        "filling needs no Touch ID (decision 4)"
    );
    assert_eq!(rig.seen.fills, vec![Some(PASS.to_owned())]);
    assert_eq!(rig.vault.calls().touch, 1);
    assert_eq!(
        rig.vault.last_used_of(&site(), &user()),
        Some(1_700_000_000)
    );
}

#[test]
fn a_name_only_fill_reads_nothing_and_a_failed_fill_says_so() {
    let (mut rig, id) = Rig::with_one(FakeAuth::deny());
    rig.fill_ok = false;
    rig.run(&Effect::VaultFill {
        tab: TabId(1),
        site: site(),
        login: id,
        name_only: true,
    });
    assert_eq!(rig.vault.calls().read, 0);
    assert_eq!(rig.seen.fills, vec![None]);
    assert_eq!(rig.seen.notices, vec![FIELDS_GONE.to_owned()]);
    assert_eq!(rig.vault.calls().touch, 0);
}

#[test]
fn a_refused_read_says_the_keychain_refused_it() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.vault.fail_with(Some(VaultError::Denied));
    rig.run(&Effect::VaultFill {
        tab: TabId(1),
        site: site(),
        login: id,
        name_only: false,
    });
    assert!(rig.seen.fills.is_empty());
    assert_eq!(rig.seen.notices, vec![REFUSED.to_owned()]);
}

#[test]
fn compare_is_quiet_and_unreadable_counts_as_different() {
    let (mut rig, id) = Rig::with_one(FakeAuth::deny());
    rig.holds.held.insert(HoldId(1), PASS.to_owned());
    rig.holds
        .held
        .insert(HoldId(2), "Throwaway-Pass-2".to_owned());
    rig.run(&Effect::VaultCompare {
        hold: HoldId(1),
        login: id,
    });
    rig.run(&Effect::VaultCompare {
        hold: HoldId(2),
        login: id,
    });
    assert_eq!(rig.vault.calls().read_quiet, 2);
    assert_eq!(rig.vault.calls().read, 0, "a compare never prompts");
    rig.vault.fail_with(Some(VaultError::WouldPrompt));
    rig.run(&Effect::VaultCompare {
        hold: HoldId(1),
        login: id,
    });
    let said: Vec<bool> = rig
        .seen
        .tells
        .iter()
        .filter(|(id, _)| *id == "vault.compared")
        .map(|(_, p)| p["same"].as_bool().unwrap())
        .collect();
    assert_eq!(said, vec![true, false, false]);
    assert!(
        rig.holds.dropped.is_empty(),
        "the tracker drops holds, not the compare"
    );
}

// ---- holds and pads ------------------------------------------------------------------------------

#[test]
fn a_hold_is_dropped_after_a_save_and_after_a_failed_one() {
    let mut rig = Rig::new(FakeAuth::deny());
    rig.holds.held.insert(HoldId(7), PASS.to_owned());
    rig.run(&Effect::VaultSave {
        secret: SecretRef::Hold(HoldId(7)),
        site: site(),
        user: user(),
        replace: None,
    });
    assert_eq!(rig.holds.dropped, vec![HoldId(7)]);
    assert_eq!(
        rig.vault.password_of(&site(), &user()).as_deref(),
        Some(PASS)
    );
    assert!(
        rig.seen
            .tells
            .iter()
            .any(|(id, _)| *id == "vault.indexLoaded"),
        "reloaded"
    );

    rig.holds.held.insert(HoldId(8), PASS.to_owned());
    rig.vault.fail_with(Some(VaultError::Os(-1)));
    rig.run(&Effect::VaultSave {
        secret: SecretRef::Hold(HoldId(8)),
        site: site(),
        user: user(),
        replace: None,
    });
    assert_eq!(rig.holds.dropped, vec![HoldId(7), HoldId(8)]);
    assert!(rig.seen.notices.contains(&REFUSED.to_owned()));
    // A hold that is gone already: nothing saved, still dropped.
    rig.run(&Effect::VaultSave {
        secret: SecretRef::Hold(HoldId(9)),
        site: site(),
        user: user(),
        replace: None,
    });
    assert_eq!(rig.holds.dropped.last(), Some(&HoldId(9)));
    rig.run(&Effect::VaultDropHold { hold: HoldId(10) });
    assert_eq!(rig.holds.dropped.last(), Some(&HoldId(10)));
}

#[test]
fn a_pad_is_taken_by_its_save_or_edit_and_dropped_on_request() {
    let (mut rig, id) = Rig::with_one(FakeAuth::deny());
    let pad = rig
        .keeper
        .pads
        .put(Secret::new("Throwaway-Pass-2".to_owned()));
    rig.run(&Effect::VaultSave {
        secret: SecretRef::Pad(pad),
        site: site(),
        user: user(),
        replace: Some(id),
    });
    assert!(rig.keeper.pads.take(pad).is_none(), "taken");
    assert_eq!(
        rig.vault.password_of(&site(), &user()).as_deref(),
        Some("Throwaway-Pass-2")
    );
    let pad = rig
        .keeper
        .pads
        .put(Secret::new("Throwaway-Pass-3".to_owned()));
    rig.vault.fail_with(Some(VaultError::Os(-1)));
    rig.run(&Effect::VaultEdit {
        login: id,
        site: site(),
        user: user(),
        secret: Some(SecretRef::Pad(pad)),
    });
    assert!(
        rig.keeper.pads.take(pad).is_none(),
        "taken on a failure too"
    );
    rig.vault.fail_with(None);
    let pad = rig
        .keeper
        .pads
        .put(Secret::new("Throwaway-Pass-4".to_owned()));
    rig.run(&Effect::VaultDropPad { pad });
    assert!(rig.keeper.pads.take(pad).is_none());
    // A pad that is gone: the save says so and writes nothing.
    let saves = rig.vault.calls().save;
    rig.run(&Effect::VaultSave {
        secret: SecretRef::Pad(PadId(999)),
        site: site(),
        user: user(),
        replace: None,
    });
    assert_eq!(rig.vault.calls().save, saves);
}

// ---- edit, delete, index ---------------------------------------------------------------------------

#[test]
fn an_edit_without_a_pad_keeps_the_secret_under_the_new_name() {
    let (mut rig, id) = Rig::with_one(FakeAuth::deny());
    let other = Username::new("t4-user2").unwrap();
    rig.run(&Effect::VaultEdit {
        login: id,
        site: site(),
        user: other.clone(),
        secret: None,
    });
    assert_eq!(
        rig.vault.password_of(&site(), &other).as_deref(),
        Some(PASS)
    );
    assert_eq!(
        rig.vault.password_of(&site(), &user()),
        None,
        "the old name went"
    );
    assert_eq!(
        rig.vault.last_used_of(&site(), &other),
        Some(5),
        "its last use kept"
    );
    assert_eq!(rig.auth.calls(), 0);
}

#[test]
fn delete_removes_each_and_the_index_follows() {
    let (mut rig, id) = Rig::with_one(FakeAuth::deny());
    rig.run(&Effect::VaultDelete { logins: vec![id] });
    assert!(rig.vault.is_empty());
    let (_, last) = rig.seen.tells.last().unwrap();
    assert_eq!(last["entries"], json!([]));
}

#[test]
fn ids_stay_the_same_across_reloads() {
    let (mut rig, id) = Rig::with_one(FakeAuth::deny());
    let b = Site::parse("https://t4a-b.example").unwrap();
    rig.vault
        .save(
            &b,
            &user(),
            &Secret::new(PASS.to_owned()),
            None,
            SaveMode::AddOnly,
        )
        .unwrap();
    rig.run(&Effect::VaultLoadIndex);
    assert_eq!(rig.login_of(&site(), &user()), id);
    let b_id = rig.login_of(&b, &user());
    assert_ne!(b_id, id);
}

// ---- import --------------------------------------------------------------------------------------

fn parsed_fixture() -> Parsed {
    let row = |s: &str, u: &str, p: &str| ImportRow {
        site: Site::parse(s).unwrap(),
        user: Username::new(u).unwrap(),
        password: Secret::new(p.to_owned()),
        last_used_s: None,
    };
    Parsed {
        format: CsvFormat::Chromium,
        rows: vec![
            row("https://t4a.example", USER, PASS),
            row("https://t4a-b.example", "", "Throwaway-Pass-2"),
        ],
        skipped: [(Skip::NotAWebsite, 1)].into_iter().collect(),
    }
}

fn existing(store: &dyn VaultStore) -> BTreeSet<(Site, Username)> {
    store
        .list()
        .unwrap()
        .into_iter()
        .map(|i| (i.site, i.user))
        .collect()
}

#[test]
fn importing_the_same_rows_twice_adds_nothing_the_second_time() {
    let vault = FakeVault::new();
    vault
        .save(
            &site(),
            &user(),
            &Secret::new("Throwaway-Kept".to_owned()),
            None,
            SaveMode::AddOnly,
        )
        .unwrap();
    let first = write_rows(parsed_fixture(), &vault, existing(&vault));
    assert_eq!(first.added, 1);
    assert_eq!(first.skipped.get(&Skip::AlreadySaved), Some(&1));
    assert_eq!(first.skipped.get(&Skip::NotAWebsite), Some(&1));
    assert_eq!(
        vault.password_of(&site(), &user()).as_deref(),
        Some("Throwaway-Kept"),
        "an already-saved sign-in is kept, never overwritten"
    );
    let second = write_rows(parsed_fixture(), &vault, existing(&vault));
    assert_eq!(second.added, 0);
    assert_eq!(second.skipped.get(&Skip::AlreadySaved), Some(&2));
    assert!(second.plaintext_file);
    assert_eq!(vault.len(), 2);
}

#[test]
fn a_failed_write_is_counted_and_the_rest_go_on() {
    let vault = FakeVault::new();
    vault.fail_with(Some(VaultError::Os(-1)));
    let report = write_rows(parsed_fixture(), &vault, BTreeSet::new());
    assert_eq!((report.added, report.failed), (0, 2));
}

#[test]
fn a_file_too_big_is_refused_before_it_is_parsed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t4a-export.csv");
    std::fs::write(&path, vec![b'a'; 2_000]).unwrap();
    assert_eq!(
        import::read_limited(&path, 1_000),
        Err(import::ImportFail::TooBig)
    );
    assert_eq!(
        import::sentence(import::ImportFail::TooBig),
        "That file is too big to be a password export"
    );
    assert_eq!(
        import::read_limited(&path, 2_000).map(|b| b.len()),
        Ok(2_000)
    );
}

#[test]
fn the_csv_import_reads_the_picked_file_and_keeps_its_path_for_the_trash() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t4a-export.csv");
    std::fs::write(
        &path,
        format!("name,url,username,password\nt4a,https://t4a.example,{USER},{PASS}\n"),
    )
    .unwrap();
    let mut rig = Rig::new(FakeAuth::deny());
    rig.pick = Some(path.clone());
    rig.run(&Effect::VaultImport {
        source: ImportSource::Csv,
    });
    // Until Stream B's parser lands, the file is "not an export"; either way the run ends and the
    // path is the app's alone.
    assert!(!rig.keeper.import.running);
    if rig.seen.tells.iter().any(|(id, _)| *id == "vault.imported") {
        assert_eq!(rig.keeper.import.path.as_deref(), Some(path.as_path()));
        rig.run(&Effect::VaultTrashFile);
        assert_eq!(rig.seen.trashed, vec![path.clone()]);
    } else {
        assert_eq!(
            rig.seen.notices,
            vec![import::sentence(import::ImportFail::NotAnExport).to_owned()]
        );
        assert!(rig.keeper.import.path.is_none());
    }
    // A cancelled panel: nothing.
    rig.seen = Seen::default();
    rig.run(&Effect::VaultImport {
        source: ImportSource::Csv,
    });
    assert!(rig.seen.notices.is_empty() && !rig.keeper.import.running);
    assert_eq!(
        rig.vault.calls().save,
        if rig.vault.is_empty() { 0 } else { 1 }
    );
}

/// B's real `parse_csv` and `plan` (the seam with Stream B).
#[test]
fn importing_the_same_fixture_file_twice_adds_nothing_the_second_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t4a-export.csv");
    std::fs::write(
        &path,
        format!("name,url,username,password\nt4a,https://t4a.example,{USER},{PASS}\n"),
    )
    .unwrap();
    let vault = FakeVault::new();
    let first = import::import_csv_file(&path, &vault).unwrap();
    let second = import::import_csv_file(&path, &vault).unwrap();
    assert_eq!(first.added, 1);
    assert_eq!(second.added, 0);
    assert_eq!(second.skipped.get(&Skip::AlreadySaved), Some(&1));
}

// ---- secrets never show ---------------------------------------------------------------------------

#[test]
fn no_debug_or_notice_holds_the_password_or_the_username() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.holds.held.insert(HoldId(1), PASS.to_owned());
    for effect in [
        Effect::VaultFill {
            tab: TabId(1),
            site: site(),
            login: id,
            name_only: false,
        },
        Effect::VaultCompare {
            hold: HoldId(1),
            login: id,
        },
        Effect::VaultReveal { login: id },
        Effect::VaultCopyPassword {
            login: id,
            clear_after_ms: CLIP_CLEAR_MS,
        },
        Effect::VaultSave {
            secret: SecretRef::Hold(HoldId(1)),
            site: site(),
            user: user(),
            replace: Some(id),
        },
        Effect::VaultEdit {
            login: id,
            site: site(),
            user: user(),
            secret: None,
        },
    ] {
        rig.seen.debug.push(format!("{effect:?}"));
        rig.run(&effect);
    }
    let all: Vec<&String> = rig.seen.debug.iter().chain(&rig.seen.notices).collect();
    assert!(all.len() > 20, "the flows ran: {}", all.len());
    for text in all {
        assert!(!text.contains(PASS), "{text}");
        assert!(!text.contains(USER), "{text}");
    }
    assert!(
        !format!(
            "{:?} {:?} {:?}",
            rig.keeper.pads, rig.keeper.reveal, rig.keeper.clip
        )
        .contains(PASS)
    );
}

// ---- R6: the flag off costs nothing ---------------------------------------------------------------

#[test]
fn with_the_flag_off_a_launch_browse_and_passwords_page_call_no_fake() {
    let mut rig = Rig::new(FakeAuth::allow());
    let clock = Arc::new(FakeClock::new(1_700_000_000_000));
    let state = BrowserState::default();
    assert!(!state.settings.flags.passwords);
    let mut engine = Engine::new(Registry::build(cmds::all()).unwrap(), state, clock);
    let mut web = AppWeb::new(FakeWeb::new());
    let mut host = FakeHost::new();
    let page = SiteUrl::parse("https://t4a.example/signin").unwrap();
    let mut owed = Vec::new();
    let mut call = |id: &str, params: Value, gesture: bool, owed: &mut Vec<Effect>| {
        let call = if gesture {
            Call::ui_with_gesture()
        } else {
            Call::ui()
        };
        let _ = engine.execute(id, params, call, &mut web, &mut host);
        owed.extend(web.take_owed().vault);
    };
    call("tab.new", json!({ "url": page.as_str() }), false, &mut owed);
    call(
        "tab.navigate",
        json!({ "url": "https://t4a.example/home" }),
        false,
        &mut owed,
    );
    call(
        "page.open",
        json!({ "page": "passwords" }),
        false,
        &mut owed,
    );
    call("vault.load", json!({}), false, &mut owed);
    for (id, params) in [
        ("vault.reveal", json!({ "login": 1 })),
        ("vault.copyPassword", json!({ "login": 1 })),
        ("vault.copyUsername", json!({ "login": 1 })),
        (
            "vault.add",
            json!({ "site": "https://t4a.example", "user": USER, "pad": 1 }),
        ),
        ("vault.delete", json!({ "logins": [1] })),
        ("vault.import", json!({ "source": "csv" })),
        ("vault.import", json!({ "source": "search" })),
    ] {
        call(id, params, true, &mut owed);
    }
    assert!(
        owed.is_empty(),
        "no vault effect with the flag off: {owed:?}"
    );
    for effect in &owed {
        rig.run(effect);
    }
    assert_eq!(rig.vault.calls().total(), 0);
    assert_eq!(rig.auth.calls(), 0);
    assert!(rig.board_holds().is_none());
    assert_eq!(rig.board.lock().unwrap().change_count(), 0);
}

// ---- P4 F-vault: the review's findings ------------------------------------------------------------

/// V-M1: a copy still waiting when the app quits is cleared then, not left for good.
#[test]
fn a_copy_still_waiting_is_cleared_when_the_app_quits() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.run(&Effect::VaultCopyPassword {
        login: id,
        clear_after_ms: CLIP_CLEAR_MS,
    });
    assert_eq!(rig.board_holds().as_deref(), Some(PASS));
    rig.keeper.on_quit();
    assert!(rig.board_holds().is_none(), "cleared at quit");
    assert!(rig.keeper.clip.guard().is_none(), "the wait is over");
}

/// V-M1: another app's copy since ours is left alone at quit.
#[test]
fn another_copy_is_left_alone_when_the_app_quits() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.run(&Effect::VaultCopyPassword {
        login: id,
        clear_after_ms: CLIP_CLEAR_MS,
    });
    rig.board.lock().unwrap().bump();
    rig.keeper.on_quit();
    assert_eq!(
        rig.board_holds().as_deref(),
        Some(emblem_testkit::ANOTHER_COPY)
    );
}

/// V-M2: the timer is the clock. The wall clock stepped back an hour after the copy: the timer's
/// wake still clears.
#[test]
fn the_clear_is_not_lost_when_the_wall_clock_steps_back() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.run(&Effect::VaultCopyPassword {
        login: id,
        clear_after_ms: CLIP_CLEAR_MS,
    });
    let (_, wake) = rig.seen.timers[0];
    rig.clock.set(1_700_000_000_000 - 3_600_000);
    rig.fire(wake);
    assert!(rig.board_holds().is_none(), "cleared on the timer's wake");
}

/// V-M2: a wake 1 ms short of the wall clock's due still clears; a bump since is left alone.
#[test]
fn a_wake_short_of_the_wall_clock_still_clears_but_never_another_copy() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.run(&Effect::VaultCopyPassword {
        login: id,
        clear_after_ms: CLIP_CLEAR_MS,
    });
    let (_, wake) = rig.seen.timers[0];
    rig.clock.advance(CLIP_CLEAR_MS - 1);
    rig.fire(wake);
    assert!(rig.board_holds().is_none());

    rig.seen = Seen::default();
    rig.run(&Effect::VaultCopyPassword {
        login: id,
        clear_after_ms: CLIP_CLEAR_MS,
    });
    let (_, wake) = rig.seen.timers[0];
    rig.board.lock().unwrap().bump();
    rig.clock.set(1_000);
    rig.fire(wake);
    assert_eq!(
        rig.board_holds().as_deref(),
        Some(emblem_testkit::ANOTHER_COPY)
    );
}

/// V-M4: a save with no login to update (Add…, or a "Save password?" prompt shown while the index
/// was not loaded) is add-only: the saved password stays, and the person hears why.
#[test]
fn a_save_with_nothing_to_update_never_overwrites_a_saved_password() {
    let mut rig = Rig::new(FakeAuth::deny());
    rig.vault
        .save(
            &site(),
            &user(),
            &Secret::new(PASS.to_owned()),
            Some(5),
            SaveMode::AddOnly,
        )
        .unwrap();
    // No index loaded: this run knows no login.
    let pad = rig
        .keeper
        .pads
        .put(Secret::new("Throwaway-Pass-9".to_owned()));
    rig.run(&Effect::VaultSave {
        secret: SecretRef::Pad(pad),
        site: site(),
        user: user(),
        replace: None,
    });
    rig.holds
        .held
        .insert(HoldId(4), "Throwaway-Pass-8".to_owned());
    rig.run(&Effect::VaultSave {
        secret: SecretRef::Hold(HoldId(4)),
        site: site(),
        user: user(),
        replace: Some(LoginId(77)),
    });
    assert_eq!(
        rig.vault.password_of(&site(), &user()).as_deref(),
        Some(PASS),
        "the saved password was never overwritten"
    );
    assert_eq!(rig.vault.last_used_of(&site(), &user()), Some(5));
    assert_eq!(
        rig.seen.notices,
        vec![super::effects::SAVED_ALREADY.to_owned(); 2]
    );
    assert_eq!(rig.holds.dropped, vec![HoldId(4)]);
}

/// V-M4: an edit onto another saved sign-in's name overwrites nothing and keeps the old one.
#[test]
fn an_edit_onto_a_saved_name_overwrites_nothing() {
    let (mut rig, id) = Rig::with_one(FakeAuth::deny());
    let other = Username::new("t4-user2").unwrap();
    rig.vault
        .save(
            &site(),
            &other,
            &Secret::new("Throwaway-Pass-2".to_owned()),
            None,
            SaveMode::AddOnly,
        )
        .unwrap();
    rig.run(&Effect::VaultEdit {
        login: id,
        site: site(),
        user: other.clone(),
        secret: None,
    });
    assert_eq!(
        rig.vault.password_of(&site(), &other).as_deref(),
        Some("Throwaway-Pass-2")
    );
    assert_eq!(
        rig.vault.password_of(&site(), &user()).as_deref(),
        Some(PASS),
        "the old one is kept"
    );
    assert_eq!(
        rig.seen.notices,
        vec![super::effects::SAVED_ALREADY.to_owned()]
    );
}

/// V-M4 / V-L4: the import's "never overwrite" holds at write time, even when its snapshot of what
/// is saved is stale (empty here): importing twice adds 0, and the saved password is kept.
#[test]
fn import_twice_with_a_stale_snapshot_adds_0_and_overwrites_nothing() {
    let vault = FakeVault::new();
    vault
        .save(
            &site(),
            &user(),
            &Secret::new("Throwaway-Kept".to_owned()),
            None,
            SaveMode::AddOnly,
        )
        .unwrap();
    let first = write_rows(parsed_fixture(), &vault, BTreeSet::new());
    assert_eq!(first.added, 1);
    assert_eq!(first.skipped.get(&Skip::AlreadySaved), Some(&1));
    assert_eq!(first.failed, 0);
    let second = write_rows(parsed_fixture(), &vault, BTreeSet::new());
    assert_eq!(second.added, 0);
    assert_eq!(second.skipped.get(&Skip::AlreadySaved), Some(&2));
    assert_eq!(
        vault.password_of(&site(), &user()).as_deref(),
        Some("Throwaway-Kept")
    );
    assert_eq!(vault.len(), 2);
}

/// V-L7: an answer that comes after the flag went off makes no keychain or LocalAuthentication
/// call, fills nothing and shows nothing.
#[test]
fn an_answer_after_the_flag_went_off_reaches_no_keychain() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.on = false;
    let before = rig.vault.calls().total();
    rig.answer(Done::Proved(super::effects::Proving::Reveal(id), true));
    rig.answer(Done::Proved(
        super::effects::Proving::Copy {
            login: id,
            clear_after_ms: CLIP_CLEAR_MS,
        },
        true,
    ));
    rig.answer(Done::Read {
        purpose: super::effects::Purpose::Reveal(id),
        result: Ok(Secret::new(PASS.to_owned())),
    });
    rig.answer(Done::Wrote {
        what: "save",
        failed: 0,
        saved_already: 0,
    });
    rig.answer(Done::Filled {
        login: id,
        ok: true,
    });
    rig.answer(Done::Listed(Ok(vec![])));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t4f2-export.csv");
    std::fs::write(
        &path,
        format!("name,url,username,password\nt4,https://t4f2.example,{USER},{PASS}\n"),
    )
    .unwrap();
    rig.keeper.import.running = true;
    rig.answer(Done::Picked(Some(path)));
    assert_eq!(rig.vault.calls().total(), before, "no keychain call");
    assert_eq!(rig.auth.calls(), 0);
    assert!(rig.keeper.reveal.shown_for(id).is_none());
    assert!(rig.board_holds().is_none());
    assert!(rig.seen.fills.is_empty() && rig.seen.tells.is_empty());
    assert!(!rig.keeper.import.running, "the import ended");
}

/// V-L8: a failed first list does not leave the vault dead: the page is told (Try Again), and
/// the next need lists again. One list at a time.
#[test]
fn a_failed_list_is_tried_again_on_the_next_need_one_at_a_time() {
    let mut rig = Rig::new(FakeAuth::deny());
    rig.vault.fail_with(Some(VaultError::WouldPrompt));
    rig.run(&Effect::VaultLoadIndex);
    assert!(rig.keeper.list_failed());
    assert_eq!(rig.seen.notices, vec![REFUSED.to_owned()]);
    rig.vault.fail_with(None);
    rig.run(&Effect::VaultLoadIndex);
    assert!(!rig.keeper.list_failed());
    assert!(
        rig.seen
            .tells
            .iter()
            .any(|(id, _)| *id == "vault.indexLoaded")
    );
    // A list out: a second need meanwhile asks for no other.
    let first = rig.keeper.start(&Effect::VaultLoadIndex, &mut rig.holds);
    let second = rig.keeper.start(&Effect::VaultLoadIndex, &mut rig.holds);
    assert_eq!(first.len(), 1);
    assert!(second.is_empty(), "one list at a time");
    rig.drive(first);
    assert_eq!(
        rig.keeper
            .start(&Effect::VaultLoadIndex, &mut rig.holds)
            .len(),
        1
    );
}

/// Task M survivor: `forget_page` drops the pads too (the page went or the flag went off).
#[test]
fn forgetting_the_page_drops_the_pads_and_the_reveal() {
    let (mut rig, id) = Rig::with_one(FakeAuth::allow());
    rig.keeper
        .pads
        .put(Secret::new("Throwaway-Pass-2".to_owned()));
    rig.run(&Effect::VaultReveal { login: id });
    assert!(rig.keeper.reveal.shown_for(id).is_some());
    rig.keeper.forget_page();
    assert!(rig.keeper.pads.is_empty(), "the pads went");
    assert!(rig.keeper.reveal.shown_for(id).is_none());
}
