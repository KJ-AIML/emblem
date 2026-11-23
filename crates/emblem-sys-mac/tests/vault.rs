//! The vault's live suite (P4 Stream A): the keychain over a THROWAWAY FILE KEYCHAIN in a temp
//! folder, and the pasteboard over a NAMED pasteboard. Never the login keychain, never the
//! person's clipboard, never Touch ID (`auth::prove` is an owner check).
//!
//! - a round trip (add, list, read, quiet read, touch, replace, delete), and an add of a saved
//!   one is `Duplicate` and changes nothing;
//! - an item with no account (the empty username);
//! - a non-default port, and http apart from https;
//! - the label filter: an item labelled `Other (t4a…)` is never listed, changed or deleted;
//! - a quiet read of an item whose access list trusts no app answers `WouldPrompt` (no dialog: the
//!   read runs on a thread with a time limit, and a dialog would be a failure);
//! - the user's keychain search list (`security list-keychains -d user`), read before, while the
//!   file keychain exists, and after: the evidence for the test-world choice (ADR-005 decision 3);
//! - a named pasteboard holds the concealed and transient markers and is cleared only while its
//!   change count is unchanged;
//! - the file keychain is deleted at the end, by its exact path.
//!
//! `harness = false` like `tests/window.rs`: `cargo test` lists it as ignored; `cargo test -p
//! emblem-sys-mac --test vault -- --ignored` runs it. No password, username or site+username pair is
//! printed: checks name what they check.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use emblem_domain::vault::Site;
use emblem_primitives::{Secret, Username};
use emblem_sys_mac::keychain::{Keychain, KeychainError, Location, TestItem};
use emblem_sys_mac::pasteboard::{self, Board};
use emblem_sys_mac::{keychain_file, search_import};

const NAME: &str = "vault_file_keychain_and_named_pasteboard";

/// The checks, in order: (what, passed).
#[derive(Default)]
struct Checks(Vec<(String, bool)>);

impl Checks {
    fn check(&mut self, what: &str, ok: bool) {
        println!("  {}  {what}", if ok { "ok  " } else { "FAIL" });
        self.0.push((what.to_owned(), ok));
    }

    fn failed(&self) -> usize {
        self.0.iter().filter(|(_, ok)| !ok).count()
    }
}

fn site(text: &str) -> Option<Site> {
    Site::parse(text)
}

fn user(text: &str) -> Option<Username> {
    Username::new(text)
}

fn pass(text: &str) -> Secret {
    Secret::new(text.to_owned())
}

/// `security list-keychains -d user`: the user's search list (read only).
fn search_list() -> String {
    Command::new("/usr/bin/security")
        .args(["list-keychains", "-d", "user"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_else(|_| "<could not run security>".to_owned())
}

fn open(path: &Path, label: &str) -> Result<Keychain, KeychainError> {
    Keychain::open(Location::File {
        path: path.to_path_buf(),
        label: label.to_owned(),
    })
}

fn keychain_suite(c: &mut Checks, path: &Path, pid: u32, before: &str) -> Option<()> {
    let label = format!("Emblem (t4a{pid})");
    let other_label = format!("Other (t4a{pid})");
    let kc = match open(path, &label) {
        Ok(kc) => kc,
        Err(e) => {
            c.check(&format!("the file keychain opens ({e})"), false);
            return None;
        }
    };
    c.check("the file keychain is made at its path", path.is_file());
    c.check(
        "making and opening it leaves the user's search list as it was",
        search_list() == before,
    );

    let a = site("https://t4a.example")?;
    let t4 = user("t4-user")?;
    // Round trip.
    c.check(
        "an empty keychain lists nothing",
        kc.list().is_ok_and(|l| l.is_empty()),
    );
    c.check(
        "add adds",
        kc.add(&a, &t4, &pass("Throwaway-Pass-1"), Some(1_700_000_000))
            .is_ok(),
    );
    let listed = kc.list().unwrap_or_default();
    c.check(
        "the list is attributes: one item, its site, user and last use",
        listed.len() == 1
            && listed[0].site == a
            && listed[0].user == t4
            && listed[0].last_used_s == Some(1_700_000_000),
    );
    c.check(
        "read gives the password",
        kc.read(&a, &t4, false)
            .is_ok_and(|s| s.same_as(&pass("Throwaway-Pass-1"))),
    );
    c.check(
        "a quiet read of our own item gives it too",
        kc.read(&a, &t4, true)
            .is_ok_and(|s| s.same_as(&pass("Throwaway-Pass-1"))),
    );
    c.check(
        "touch sets the last use",
        kc.touch(&a, &t4, 1_800_000_000).is_ok(),
    );
    c.check(
        "touch is in the list and keeps the password",
        kc.list()
            .is_ok_and(|l| l.len() == 1 && l[0].last_used_s == Some(1_800_000_000))
            && kc
                .read(&a, &t4, true)
                .is_ok_and(|s| s.same_as(&pass("Throwaway-Pass-1"))),
    );
    c.check(
        "an add of a saved one is Duplicate and keeps the saved password (V-M4)",
        kc.add(&a, &t4, &pass("Throwaway-Pass-9"), None).err() == Some(KeychainError::Duplicate)
            && kc.list().is_ok_and(|l| l.len() == 1)
            && kc
                .read(&a, &t4, true)
                .is_ok_and(|s| s.same_as(&pass("Throwaway-Pass-1"))),
    );
    c.check(
        "replace updates in place",
        kc.replace(&a, &t4, &pass("Throwaway-Pass-2"), None).is_ok()
            && kc.list().is_ok_and(|l| l.len() == 1)
            && kc
                .read(&a, &t4, true)
                .is_ok_and(|s| s.same_as(&pass("Throwaway-Pass-2"))),
    );

    // The empty account.
    let nobody = user("")?;
    c.check(
        "an item with no username saves",
        kc.add(&a, &nobody, &pass("Throwaway-Pass-3"), None).is_ok(),
    );
    c.check(
        "it is listed as the empty username, beside the other",
        kc.list()
            .is_ok_and(|l| l.len() == 2 && l.iter().any(|i| i.user.is_empty())),
    );
    c.check(
        "it reads back",
        kc.read(&a, &nobody, true)
            .is_ok_and(|s| s.same_as(&pass("Throwaway-Pass-3"))),
    );
    c.check(
        "it deletes, and only it",
        kc.delete(&a, &nobody).is_ok() && kc.list().is_ok_and(|l| l.len() == 1 && l[0].user == t4),
    );

    // Port and scheme apart.
    let a_port = site("https://t4a.example:8443")?;
    let a_clear = site("http://t4a.example")?;
    c.check(
        "a non-default port and http are items of their own",
        kc.add(&a_port, &t4, &pass("Throwaway-Pass-4"), None)
            .is_ok()
            && kc
                .add(&a_clear, &t4, &pass("Throwaway-Pass-5"), None)
                .is_ok()
            && kc.list().is_ok_and(|l| l.len() == 3),
    );
    let listed = kc.list().unwrap_or_default();
    c.check(
        "the list reads the port and the scheme back",
        listed
            .iter()
            .any(|i| i.site == a_port && i.site.port() == Some(8443))
            && listed
                .iter()
                .any(|i| i.site == a_clear && i.site.is_clear()),
    );
    c.check(
        "each reads its own password",
        kc.read(&a_port, &t4, true)
            .is_ok_and(|s| s.same_as(&pass("Throwaway-Pass-4")))
            && kc
                .read(&a_clear, &t4, true)
                .is_ok_and(|s| s.same_as(&pass("Throwaway-Pass-5")))
            && kc
                .read(&a, &t4, true)
                .is_ok_and(|s| s.same_as(&pass("Throwaway-Pass-2"))),
    );
    c.check(
        "a missing item is NotFound",
        kc.read(&site("https://t4a-none.example")?, &t4, true).err()
            == Some(KeychainError::NotFound)
            && kc.delete(&site("https://t4a-none.example")?, &t4).err()
                == Some(KeychainError::NotFound),
    );

    // The label filter: another app's items for the same site and account, in Search's shape (the
    // authentication type HTML form) and in git's (the default one).
    let other = match open(path, &other_label) {
        Ok(other) => other,
        Err(e) => {
            c.check(&format!("a second handle opens ({e})"), false);
            return None;
        }
    };
    let made = other.add_for_test(
        TestItem::AnotherApp { html_form: true },
        &a,
        &t4,
        &pass("Throwaway-Other-1"),
    );
    c.check(
        &format!("another app's item for the same site and user is made ({made:?})"),
        made.is_ok(),
    );
    let git = open(path, &format!("Git (t4a{pid})")).ok()?;
    let made = git.add_for_test(
        TestItem::AnotherApp { html_form: false },
        &a,
        &t4,
        &pass("Throwaway-Git-1"),
    );
    c.check(&format!("and one in git's shape ({made:?})"), made.is_ok());
    c.check(
        "they are never in our list",
        kc.list().is_ok_and(|l| l.len() == 3)
            && other.list_foreign(&other_label).is_ok_and(|l| l.len() == 1),
    );
    let theirs_intact = |other: &Keychain, git: &Keychain| {
        other
            .read_labelled(&other_label, &a, &t4, true)
            .is_ok_and(|s| s.same_as(&pass("Throwaway-Other-1")))
            && git
                .read_labelled(&format!("Git (t4a{pid})"), &a, &t4, true)
                .is_ok_and(|s| s.same_as(&pass("Throwaway-Git-1")))
    };
    let saved = kc.replace(&a, &t4, &pass("Throwaway-Pass-6"), None);
    let read = kc
        .read(&a, &t4, true)
        .map(|s| s.same_as(&pass("Throwaway-Pass-6")));
    let intact = theirs_intact(&other, &git);
    c.check(
        &format!("our save updates ours and does not change theirs ({saved:?} {read:?} {intact})"),
        saved.is_ok() && read == Ok(true) && intact,
    );
    c.check(
        "our touch does not touch theirs",
        kc.touch(&a, &t4, 1_900_000_000).is_ok()
            && other
                .list_foreign(&other_label)
                .is_ok_and(|l| l.len() == 1 && l[0].last_used_s.is_none()),
    );
    c.check(
        "our delete does not delete theirs",
        kc.delete(&a, &t4).is_ok()
            && theirs_intact(&other, &git)
            && kc.read(&a, &t4, true).err() == Some(KeychainError::NotFound),
    );
    c.check(
        "with theirs there, a new save of ours is no duplicate",
        kc.add(&a, &t4, &pass("Throwaway-Pass-7"), None).is_ok()
            && kc
                .read(&a, &t4, true)
                .is_ok_and(|s| s.same_as(&pass("Throwaway-Pass-7")))
            && theirs_intact(&other, &git),
    );
    c.check(
        "list_foreign (the Search import) lists the other label only",
        search_import::items(&kc, &other_label).is_ok_and(|l| l.len() == 1 && l[0].site == a),
    );
    let foreign = search_import::items(&kc, &other_label).unwrap_or_default();
    c.check(
        "and reads its item quietly in a test",
        foreign.first().is_some_and(|item| {
            search_import::secret(&kc, &other_label, item, true)
                .is_ok_and(|s| s.same_as(&pass("Throwaway-Other-1")))
        }),
    );

    // An item whose access list trusts no app: a quiet read must not show a dialog.
    let locked_label = format!("Locked (t4a{pid})");
    let locked = open(path, &locked_label).ok()?;
    let b = site("https://t4a-locked.example")?;
    let made = locked.add_for_test(TestItem::TrustsNoApp, &b, &t4, &pass("Throwaway-Locked-1"));
    c.check(
        &format!("an item trusting no app is made ({made:?})"),
        made.is_ok(),
    );
    if made.is_ok() {
        let (tx, rx) = mpsc::channel();
        let p = path.to_path_buf();
        let l = locked_label.clone();
        std::thread::spawn(move || {
            let got = open(&p, &l).and_then(|k| k.read(&b, &t4, true)).err();
            let _gone = tx.send(got);
        });
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(err) => c.check(
                &format!("its quiet read answers WouldPrompt ({err:?})"),
                err == Some(KeychainError::WouldPrompt),
            ),
            Err(_) => c.check(
                "its quiet read answered within 15 s (a dialog may be up: say Deny)",
                false,
            ),
        }
    }
    drop(kc);
    drop(other);
    drop(git);
    drop(locked);
    Some(())
}

fn pasteboard_suite(c: &mut Checks, pid: u32) {
    let board = Board::Named(format!("app.emblem.test.t4a{pid}"));
    let put = pasteboard::put_concealed(&board, &pass("Throwaway-Pass-1"));
    c.check("a concealed copy goes on the named board", put.is_ok());
    let count = put.unwrap_or(-1);
    let types = pasteboard::types(&board);
    c.check(
        "it holds the text, concealed and transient",
        pasteboard::holds_text(&board, "Throwaway-Pass-1")
            && types.iter().any(|t| t == pasteboard::TEXT_TYPE)
            && types.iter().any(|t| t == pasteboard::CONCEALED_TYPE)
            && types.iter().any(|t| t == pasteboard::TRANSIENT_TYPE),
    );
    c.check(
        "the text and both markers are ONE item, written in one write (V-L6)",
        pasteboard::item_types(&board).len() == 1
            && pasteboard::item_types(&board).first().is_some_and(|t| {
                t.iter().any(|t| t == pasteboard::TEXT_TYPE)
                    && t.iter().any(|t| t == pasteboard::CONCEALED_TYPE)
                    && t.iter().any(|t| t == pasteboard::TRANSIENT_TYPE)
            }),
    );
    c.check(
        "the change count answered is the board's",
        pasteboard::change_count(&board) == count,
    );
    c.check(
        "a stale count does not clear",
        !pasteboard::clear_if_unchanged(&board, count - 1)
            && pasteboard::holds_text(&board, "Throwaway-Pass-1"),
    );
    // On schedule: a moment later, with nothing copied since, it clears.
    std::thread::sleep(Duration::from_millis(200));
    c.check(
        "cleared on schedule while unchanged",
        pasteboard::clear_if_unchanged(&board, count)
            && !pasteboard::holds_text(&board, "Throwaway-Pass-1")
            && !pasteboard::types(&board)
                .iter()
                .any(|t| t == pasteboard::CONCEALED_TYPE),
    );
    // Another copy in between: left alone.
    let mine = pasteboard::put_concealed(&board, &pass("Throwaway-Pass-1")).unwrap_or(-1);
    let theirs = pasteboard::put_text(&board, "t4a another copy");
    c.check(
        "after another copy, the old count does not clear it",
        theirs.is_ok()
            && !pasteboard::clear_if_unchanged(&board, mine)
            && pasteboard::holds_text(&board, "t4a another copy"),
    );
    c.check(
        "a plain copy has no concealed marker",
        !pasteboard::types(&board)
            .iter()
            .any(|t| t == pasteboard::CONCEALED_TYPE),
    );
    let _ = pasteboard::clear_if_unchanged(&board, pasteboard::change_count(&board));
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--list") {
        println!("{NAME}: test");
        return;
    }
    if !args
        .iter()
        .any(|a| a == "--ignored" || a == "--include-ignored")
    {
        println!("\nrunning 1 test\ntest {NAME} ... ignored, a live keychain and pasteboard\n");
        println!("test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out\n");
        return;
    }
    println!("\nrunning 1 test\ntest {NAME} (live)");
    let mut c = Checks::default();
    let pid = std::process::id();
    let Ok(dir) = tempfile::Builder::new().prefix("emblem-t4a-").tempdir() else {
        println!("  FAIL  a temp folder");
        std::process::exit(1);
    };
    let vault_dir: PathBuf = dir.path().join("vault");
    let path = vault_dir.join("emblem-test.keychain-db");
    let before = search_list();

    let ran = keychain_suite(&mut c, &path, pid, &before);
    c.check("the keychain suite ran to its end", ran.is_some());

    let deleted = keychain_file::delete(&path);
    c.check(
        &format!("the file keychain is deleted by its path ({deleted:?})"),
        deleted.is_ok() && !path.exists(),
    );
    let after = search_list();
    c.check(
        "the user's search list is the same before and after",
        before == after,
    );
    let _ = std::fs::remove_dir(&vault_dir);

    pasteboard_suite(&mut c, pid);

    let failed = c.failed();
    let passed = c.0.len() - failed;
    println!("  {passed} checks passed, {failed} failed");
    if failed == 0 {
        println!("test {NAME} ... ok\n");
        println!("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n");
    } else {
        println!("test {NAME} ... FAILED\n");
        println!(
            "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n"
        );
        drop(dir);
        std::process::exit(1);
    }
}
