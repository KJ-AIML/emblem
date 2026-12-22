//! The vault's fakes (P4): `FakeVault` (a `VaultStore` in memory), `FakeAuth` (an `Authenticator`
//! that answers what the test said) and `FakeBoard` (a `SecretBoard` with a change count). Tests
//! only: a dev-dependency, so the app cannot name them, and no test touches a keychain, the
//! LocalAuthentication sheet or the person's clipboard (R3, R9).
//!
//! Each counts its calls, so a test can show that a flag that is off, or a denied Touch ID, made
//! none.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use emblem_domain::vault::Site;
use emblem_engine::{
    Authenticator, KeptItem, Proof, SaveMode, SecretBoard, VaultError, VaultStore,
};
use emblem_primitives::{Secret, Username};

/// How many times each `VaultStore` method was called (failed calls included).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VaultCalls {
    pub list: usize,
    pub read: usize,
    pub read_quiet: usize,
    pub save: usize,
    pub touch: usize,
    pub delete: usize,
}

impl VaultCalls {
    /// Every call, whatever the method.
    pub fn total(&self) -> usize {
        self.list + self.read + self.read_quiet + self.save + self.touch + self.delete
    }
}

/// One saved item: the password as text (a test's fake one) and when it was last used.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    password: String,
    last_used_s: Option<u64>,
}

#[derive(Debug, Default)]
struct Inner {
    items: BTreeMap<(Site, Username), Item>,
    calls: VaultCalls,
    fail: Option<VaultError>,
}

/// A `VaultStore` in memory. `fail_with(Some(e))` makes every call fail with `e` until
/// `fail_with(None)`; the call is still counted.
#[derive(Debug, Default)]
pub struct FakeVault {
    inner: Mutex<Inner>,
}

impl FakeVault {
    pub fn new() -> FakeVault {
        FakeVault::default()
    }

    /// Every call from now on fails with `e` (`None`: they work again).
    pub fn fail_with(&self, e: Option<VaultError>) {
        self.with(|inner| inner.fail = e);
    }

    /// The calls so far.
    pub fn calls(&self) -> VaultCalls {
        self.with(|inner| inner.calls)
    }

    /// How many items are saved (not a call: the counters do not move).
    pub fn len(&self) -> usize {
        self.with(|inner| inner.items.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The password saved for (`site`, `user`), for a test to check (not a call).
    pub fn password_of(&self, site: &Site, user: &Username) -> Option<String> {
        self.with(|inner| {
            inner
                .items
                .get(&(site.clone(), user.clone()))
                .map(|i| i.password.clone())
        })
    }

    /// The last-used time saved for (`site`, `user`) (not a call).
    pub fn last_used_of(&self, site: &Site, user: &Username) -> Option<u64> {
        self.with(|inner| {
            inner
                .items
                .get(&(site.clone(), user.clone()))
                .and_then(|i| i.last_used_s)
        })
    }

    fn with<R>(&self, f: impl FnOnce(&mut Inner) -> R) -> R {
        // A test that panicked while holding the lock poisons it; the data is still what it was.
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut guard)
    }

    /// Counts a call of `which` and answers the failure the test asked for, if any.
    fn call<R>(
        &self,
        which: fn(&mut VaultCalls) -> &mut usize,
        f: impl FnOnce(&mut BTreeMap<(Site, Username), Item>) -> Result<R, VaultError>,
    ) -> Result<R, VaultError> {
        self.with(|inner| {
            *which(&mut inner.calls) += 1;
            match inner.fail {
                Some(e) => Err(e),
                None => f(&mut inner.items),
            }
        })
    }
}

impl VaultStore for FakeVault {
    fn list(&self) -> Result<Vec<KeptItem>, VaultError> {
        self.call(
            |c| &mut c.list,
            |items| {
                Ok(items
                    .iter()
                    .map(|((site, user), item)| KeptItem {
                        site: site.clone(),
                        user: user.clone(),
                        last_used_s: item.last_used_s,
                    })
                    .collect())
            },
        )
    }

    fn read(&self, site: &Site, user: &Username) -> Result<Secret, VaultError> {
        self.call(
            |c| &mut c.read,
            |items| {
                items
                    .get(&(site.clone(), user.clone()))
                    .map(|i| Secret::new(i.password.clone()))
                    .ok_or(VaultError::NotFound)
            },
        )
    }

    fn read_quiet(&self, site: &Site, user: &Username) -> Result<Secret, VaultError> {
        self.call(
            |c| &mut c.read_quiet,
            |items| {
                items
                    .get(&(site.clone(), user.clone()))
                    .map(|i| Secret::new(i.password.clone()))
                    .ok_or(VaultError::NotFound)
            },
        )
    }

    /// As the keychain does: `AddOnly` of a saved one is `Duplicate` and changes nothing;
    /// `Replace` overwrites (or adds); `None` keeps a saved one's last-used time.
    fn save(
        &self,
        site: &Site,
        user: &Username,
        secret: &Secret,
        last_used_s: Option<u64>,
        mode: SaveMode,
    ) -> Result<(), VaultError> {
        self.call(
            |c| &mut c.save,
            |items| {
                let key = (site.clone(), user.clone());
                let saved = items.get(&key).and_then(|i| i.last_used_s);
                if mode == SaveMode::AddOnly && items.contains_key(&key) {
                    return Err(VaultError::Duplicate);
                }
                items.insert(
                    key,
                    Item {
                        password: secret.expose().to_owned(),
                        last_used_s: last_used_s.or(saved),
                    },
                );
                Ok(())
            },
        )
    }

    fn touch(&self, site: &Site, user: &Username, at_s: u64) -> Result<(), VaultError> {
        self.call(
            |c| &mut c.touch,
            |items| {
                let item = items
                    .get_mut(&(site.clone(), user.clone()))
                    .ok_or(VaultError::NotFound)?;
                item.last_used_s = Some(at_s);
                Ok(())
            },
        )
    }

    fn delete(&self, site: &Site, user: &Username) -> Result<(), VaultError> {
        self.call(
            |c| &mut c.delete,
            |items| {
                items
                    .remove(&(site.clone(), user.clone()))
                    .map(|_| ())
                    .ok_or(VaultError::NotFound)
            },
        )
    }
}

/// An `Authenticator` that answers at once with what it was made with, and counts the questions.
#[derive(Debug)]
pub struct FakeAuth {
    answer: Proof,
    calls: AtomicUsize,
    reasons: Mutex<Vec<String>>,
}

impl FakeAuth {
    /// Answers every question with `answer`.
    pub fn answering(answer: Proof) -> FakeAuth {
        FakeAuth {
            answer,
            calls: AtomicUsize::new(0),
            reasons: Mutex::new(Vec::new()),
        }
    }

    /// Says yes to every question.
    pub fn allow() -> FakeAuth {
        FakeAuth::answering(Proof::Allowed)
    }

    /// Says no to every question (the person cancelled, or failed).
    pub fn deny() -> FakeAuth {
        FakeAuth::answering(Proof::Denied)
    }

    /// A Mac that can't ask (no Touch ID and no login password).
    pub fn cannot() -> FakeAuth {
        FakeAuth::answering(Proof::NotPossible)
    }

    /// The reasons it was asked with, in order.
    pub fn reasons(&self) -> Vec<String> {
        self.reasons.lock().map(|r| r.clone()).unwrap_or_default()
    }

    /// How many times `prove` was called.
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Authenticator for FakeAuth {
    fn authenticate(&self, reason: &str, done: Box<dyn FnOnce(Proof) + Send>) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut r) = self.reasons.lock() {
            r.push(reason.to_owned());
        }
        done(self.answer);
    }
}

/// A `SecretBoard` in memory: what it holds, and a change count that moves on every write, as
/// NSPasteboard's does. `bump()` is another app's copy.
#[derive(Debug, Default)]
pub struct FakeBoard {
    contents: Option<String>,
    count: i64,
}

/// What `FakeBoard::contents` says after `bump()`: another app's copy, not ours.
pub const ANOTHER_COPY: &str = "(another app's copy)";

impl FakeBoard {
    pub fn new() -> FakeBoard {
        FakeBoard::default()
    }

    /// What the board holds now (`None`: empty).
    pub fn contents(&self) -> Option<&str> {
        self.contents.as_deref()
    }

    /// Another app copied something: the count moves on and the contents are `ANOTHER_COPY`.
    pub fn bump(&mut self) {
        self.count = self.count.saturating_add(1);
        self.contents = Some(ANOTHER_COPY.to_owned());
    }
}

impl SecretBoard for FakeBoard {
    fn put(&mut self, s: &Secret) -> Result<i64, VaultError> {
        self.count = self.count.saturating_add(1);
        self.contents = Some(s.expose().to_owned());
        Ok(self.count)
    }

    fn change_count(&self) -> i64 {
        self.count
    }

    fn clear_if_unchanged(&mut self, count: i64) -> bool {
        if self.count != count {
            return false;
        }
        // Clearing is a change too, as on the real pasteboard.
        self.count = self.count.saturating_add(1);
        self.contents = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> Site {
        Site::parse("https://example.com").unwrap()
    }

    fn user() -> Username {
        Username::new("t4-user").unwrap()
    }

    #[test]
    fn the_fake_vault_keeps_reads_and_counts() {
        let v = FakeVault::new();
        assert!(v.is_empty());
        let pass = Secret::new("Throwaway-Pass-1".to_owned());
        v.save(&site(), &user(), &pass, Some(5), SaveMode::AddOnly)
            .unwrap();
        assert_eq!(v.len(), 1);
        assert!(v.read(&site(), &user()).unwrap().same_as(&pass));
        assert!(v.read_quiet(&site(), &user()).unwrap().same_as(&pass));
        let listed = v.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].site, site());
        assert_eq!(listed[0].last_used_s, Some(5));
        v.touch(&site(), &user(), 9).unwrap();
        assert_eq!(v.last_used_of(&site(), &user()), Some(9));
        // An add-only save of a saved one is refused and changes nothing (V-M4).
        assert_eq!(
            v.save(
                &site(),
                &user(),
                &Secret::new("Throwaway-Pass-9".to_owned()),
                Some(1),
                SaveMode::AddOnly,
            )
            .unwrap_err(),
            VaultError::Duplicate
        );
        assert_eq!(
            v.password_of(&site(), &user()).as_deref(),
            Some("Throwaway-Pass-1")
        );
        assert_eq!(v.last_used_of(&site(), &user()), Some(9));
        // A replace updates, and keeps the last use when given none.
        v.save(
            &site(),
            &user(),
            &Secret::new("Throwaway-Pass-2".to_owned()),
            None,
            SaveMode::Replace,
        )
        .unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(
            v.password_of(&site(), &user()).as_deref(),
            Some("Throwaway-Pass-2")
        );
        assert_eq!(v.last_used_of(&site(), &user()), Some(9));
        v.delete(&site(), &user()).unwrap();
        assert!(v.is_empty());
        assert_eq!(v.read(&site(), &user()).unwrap_err(), VaultError::NotFound);
        assert_eq!(
            v.delete(&site(), &user()).unwrap_err(),
            VaultError::NotFound
        );
        assert_eq!(
            v.touch(&site(), &user(), 1).unwrap_err(),
            VaultError::NotFound
        );
        assert_eq!(
            v.calls(),
            VaultCalls {
                list: 1,
                read: 2,
                read_quiet: 1,
                save: 3,
                touch: 2,
                delete: 2,
            }
        );
        assert_eq!(v.calls().total(), 11);
    }

    #[test]
    fn the_fake_vault_fails_every_call_when_told_and_still_counts() {
        let v = FakeVault::new();
        v.fail_with(Some(VaultError::WouldPrompt));
        assert_eq!(v.list().unwrap_err(), VaultError::WouldPrompt);
        assert_eq!(
            v.save(
                &site(),
                &user(),
                &Secret::new("x".to_owned()),
                None,
                SaveMode::Replace
            )
            .unwrap_err(),
            VaultError::WouldPrompt
        );
        assert!(v.is_empty(), "a failed save keeps nothing");
        assert_eq!(v.calls().total(), 2);
        v.fail_with(None);
        assert!(v.list().unwrap().is_empty());
    }

    #[test]
    fn the_fake_auth_answers_what_it_was_made_with_and_counts() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        for (auth, want) in [(FakeAuth::allow(), true), (FakeAuth::deny(), false)] {
            assert_eq!(auth.calls(), 0);
            let got = Arc::new(AtomicBool::new(!want));
            let into = Arc::clone(&got);
            auth.prove(
                "reveal",
                Box::new(move |ok| into.store(ok, Ordering::SeqCst)),
            );
            assert_eq!(got.load(Ordering::SeqCst), want);
            auth.prove("copy", Box::new(|_| {}));
            assert_eq!(auth.calls(), 2);
            assert_eq!(auth.reasons(), ["reveal", "copy"]);
        }
        // The whole answer, a Mac that can't ask included; `prove` says no to it.
        let cannot = FakeAuth::cannot();
        let got = Arc::new(Mutex::new(None));
        let into = Arc::clone(&got);
        cannot.authenticate("allow", Box::new(move |p| *into.lock().unwrap() = Some(p)));
        assert_eq!(*got.lock().unwrap(), Some(Proof::NotPossible));
        let said = Arc::new(AtomicBool::new(true));
        let into = Arc::clone(&said);
        cannot.prove("x", Box::new(move |ok| into.store(ok, Ordering::SeqCst)));
        assert!(!said.load(Ordering::SeqCst));
    }

    #[test]
    fn the_fake_board_clears_only_when_nothing_else_was_copied() {
        let mut b = FakeBoard::new();
        assert_eq!(b.contents(), None);
        let n = b.put(&Secret::new("Throwaway-Pass-1".to_owned())).unwrap();
        assert_eq!(b.change_count(), n);
        assert_eq!(b.contents(), Some("Throwaway-Pass-1"));
        assert!(b.clear_if_unchanged(n));
        assert_eq!(b.contents(), None);
        assert!(b.change_count() > n);

        let n = b.put(&Secret::new("Throwaway-Pass-1".to_owned())).unwrap();
        b.bump();
        assert!(!b.clear_if_unchanged(n));
        assert_eq!(b.contents(), Some(ANOTHER_COPY));
    }
}
