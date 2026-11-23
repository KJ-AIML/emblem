//! Where this world's passwords are kept (P4 decisions 3, 4 and 17): the store, the authenticator
//! and the clipboard. The real world: the login keychain, Touch ID and the person's clipboard.
//! Every test world: a file keychain in its own folder (or memory), `EMBLEM_TEST_AUTH` (default
//! deny) and a named pasteboard; never the login keychain (R9).
//!
//! P4 Task 0: memory, deny and a memory board for every world. These are this file's own: the app
//! cannot use the testkit's fakes (a dev-dependency).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use emblem_domain::vault::Site;
use emblem_engine::{Authenticator, KeptItem, SecretBoard, VaultError, VaultStore};
use emblem_primitives::{Secret, Username, World};

/// What `vault::effects::run` works with.
#[allow(dead_code, reason = "P4 skeleton: A removes this")]
pub struct VaultBackend {
    pub store: Box<dyn VaultStore>,
    pub auth: Box<dyn Authenticator>,
    pub board: Box<dyn SecretBoard>,
}

/// The backend of `world`, whose folder is `folder`. Task 0: memory, deny, memory, for every world.
pub fn for_world(_world: &World, _folder: &Path) -> VaultBackend {
    VaultBackend {
        store: Box::new(MemoryVault::default()),
        auth: Box::new(DenyAuth),
        board: Box::new(MemoryBoard::default()),
    }
}

/// The saved items of a `MemoryVault`: the password and when it was last used, by site and user.
type Items = BTreeMap<(Site, Username), (Secret, Option<u64>)>;

/// Passwords in memory, for this run only.
#[derive(Default)]
struct MemoryVault {
    items: Mutex<Items>,
}

impl MemoryVault {
    fn with<R>(&self, f: impl FnOnce(&mut Items) -> R) -> R {
        let mut items = self
            .items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut items)
    }
}

impl VaultStore for MemoryVault {
    fn list(&self) -> Result<Vec<KeptItem>, VaultError> {
        Ok(self.with(|items| {
            items
                .iter()
                .map(|((site, user), (_, last_used_s))| KeptItem {
                    site: site.clone(),
                    user: user.clone(),
                    last_used_s: *last_used_s,
                })
                .collect()
        }))
    }

    fn read(&self, site: &Site, user: &Username) -> Result<Secret, VaultError> {
        self.with(|items| {
            items
                .get(&(site.clone(), user.clone()))
                .map(|(secret, _)| Secret::new(secret.expose().to_owned()))
                .ok_or(VaultError::NotFound)
        })
    }

    fn read_quiet(&self, site: &Site, user: &Username) -> Result<Secret, VaultError> {
        self.read(site, user)
    }

    fn save(
        &self,
        site: &Site,
        user: &Username,
        secret: &Secret,
        last_used_s: Option<u64>,
    ) -> Result<(), VaultError> {
        self.with(|items| {
            items.insert(
                (site.clone(), user.clone()),
                (Secret::new(secret.expose().to_owned()), last_used_s),
            );
        });
        Ok(())
    }

    fn touch(&self, site: &Site, user: &Username, at_s: u64) -> Result<(), VaultError> {
        self.with(|items| {
            let (_, last) = items
                .get_mut(&(site.clone(), user.clone()))
                .ok_or(VaultError::NotFound)?;
            *last = Some(at_s);
            Ok(())
        })
    }

    fn delete(&self, site: &Site, user: &Username) -> Result<(), VaultError> {
        self.with(|items| {
            items
                .remove(&(site.clone(), user.clone()))
                .map(|_| ())
                .ok_or(VaultError::NotFound)
        })
    }
}

/// Says no to every question, without asking anyone.
struct DenyAuth;

impl Authenticator for DenyAuth {
    fn prove(&self, _reason: &str, done: Box<dyn FnOnce(bool) + Send>) {
        done(false);
    }
}

/// A clipboard in memory, with a change count.
#[derive(Default)]
struct MemoryBoard {
    contents: Option<Secret>,
    count: i64,
}

impl SecretBoard for MemoryBoard {
    fn put(&mut self, s: &Secret) -> Result<i64, VaultError> {
        self.count = self.count.saturating_add(1);
        self.contents = Some(Secret::new(s.expose().to_owned()));
        Ok(self.count)
    }

    fn change_count(&self) -> i64 {
        self.count
    }

    fn clear_if_unchanged(&mut self, count: i64) -> bool {
        if self.count != count {
            return false;
        }
        self.count = self.count.saturating_add(1);
        self.contents = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_0_gives_every_world_memory_and_a_no() {
        for world in [World::Real, World::parse("t4z").unwrap()] {
            let b = for_world(&world, Path::new("/nonexistent"));
            assert!(b.store.list().unwrap().is_empty());
            let said = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let into = std::sync::Arc::clone(&said);
            b.auth.prove(
                "test",
                Box::new(move |ok| into.store(ok, std::sync::atomic::Ordering::SeqCst)),
            );
            assert!(!said.load(std::sync::atomic::Ordering::SeqCst));
            assert_eq!(b.board.change_count(), 0);
        }
    }

    #[test]
    fn the_memory_vault_and_board_keep_what_they_are_given() {
        let v = MemoryVault::default();
        let site = Site::parse("https://example.com").unwrap();
        let user = Username::new("t4-user").unwrap();
        let pass = Secret::new("Throwaway-Pass-1".to_owned());
        v.save(&site, &user, &pass, None).unwrap();
        assert!(v.read(&site, &user).unwrap().same_as(&pass));
        v.touch(&site, &user, 7).unwrap();
        assert_eq!(v.list().unwrap()[0].last_used_s, Some(7));
        v.delete(&site, &user).unwrap();
        assert_eq!(
            v.read_quiet(&site, &user).unwrap_err(),
            VaultError::NotFound
        );

        let mut b = MemoryBoard::default();
        let n = b.put(&pass).unwrap();
        assert!(!b.clear_if_unchanged(n - 1));
        assert!(b.clear_if_unchanged(n));
        assert!(b.contents.is_none());
    }
}
