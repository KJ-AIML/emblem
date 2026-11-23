//! Where this world's passwords are kept (P4 decisions 3, 4 and 17): the store, the authenticator
//! and the clipboard, each the engine's port trait over `emblem-sys-mac`.
//!
//! - **The real world:** the login keychain (`Location::Login { label: "Emblem" }`), Touch ID or the
//!   Mac's password (`auth::prove`), and the person's clipboard (`Board::General`).
//! - **Every test world** (`--world NAME`, `dev`, the bench bundle): a file keychain in the world's
//!   own folder (`<folder>/vault/emblem-test.keychain-db`: making it leaves the user's keychain
//!   search list as it was, measured by the live suite), read only quietly (a test world never
//!   shows a prompt); `EMBLEM_TEST_AUTH` read once at launch (`allow` allows, anything else
//!   denies); and the named pasteboard `app.emblem.test.<world>`. A test world NEVER gets the login
//!   keychain (R9): if its file keychain cannot be opened, it keeps its passwords in memory.
//!
//! A keychain call may block (a real-world read can show the system's prompt), so the app makes
//! every store call on GPUI's background executor (`effects`); the main thread never waits on one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use emblem_domain::vault::Site;
use emblem_engine::{Authenticator, KeptItem, SecretBoard, VaultError, VaultStore};
use emblem_primitives::{Secret, Username, World};
use emblem_sys_mac::auth::{self, AuthResult};
use emblem_sys_mac::keychain::{self, Keychain, KeychainError, KeychainItem, Location};
use emblem_sys_mac::pasteboard::{self, Board};
use emblem_sys_mac::search_import;

/// The environment switch of a test world's authenticator: `allow`, or anything else (deny).
pub const TEST_AUTH_ENV: &str = "EMBLEM_TEST_AUTH";

/// Another app's passwords, for the import (Search's items in the keychain).
pub trait ForeignVault: Send + Sync {
    /// The items, attributes only (no prompt).
    fn list(&self) -> Result<Vec<KeptItem>, VaultError>;
    /// One item's password (the real world: the system's per-item prompt; a test world: quiet).
    fn read(&self, site: &Site, user: &Username) -> Result<Secret, VaultError>;
}

/// What `vault::effects` works with.
pub struct VaultBackend {
    pub store: Arc<dyn VaultStore>,
    pub auth: Arc<dyn Authenticator>,
    pub board: Box<dyn SecretBoard>,
    /// Search's items (`None`: this world has no keychain to read them from).
    pub search: Option<Arc<dyn ForeignVault>>,
}

/// The keychain `world` uses, whose folder is `folder`: the login keychain for the real world,
/// the world's own file keychain for every other. Never `Login` for a test world.
pub fn location_for(world: &World, folder: &Path) -> Location {
    match world {
        World::Real => Location::Login {
            label: keychain::LABEL.to_owned(),
        },
        World::Named(_) => Location::File {
            path: file_keychain_path(folder),
            label: keychain::LABEL.to_owned(),
        },
    }
}

/// A test world's file keychain: `<folder>/vault/emblem-test.keychain-db`.
pub fn file_keychain_path(folder: &Path) -> PathBuf {
    folder.join("vault").join("emblem-test.keychain-db")
}

/// The clipboard `world` uses: the person's for the real world, a named one for every other.
pub fn board_for(world: &World) -> Board {
    match world {
        World::Real => Board::General,
        World::Named(name) => Board::Named(format!("app.emblem.test.{}", name.as_str())),
    }
}

/// Whether a test world's authenticator allows: only `EMBLEM_TEST_AUTH=allow`.
pub fn test_auth_allows(value: Option<&str>) -> bool {
    value == Some("allow")
}

/// The backend of `world`, whose folder is `folder` (see the module docs). Nothing is opened
/// here: the keychain is opened by the first call that needs it (with the `passwords` flag off
/// there is none, so a launch makes no keychain call at all).
pub fn for_world(world: &World, folder: &Path) -> VaultBackend {
    let test = !matches!(world, World::Real);
    let auth: Arc<dyn Authenticator> = if test {
        let value = std::env::var(TEST_AUTH_ENV).ok();
        Arc::new(TestAuth {
            allow: test_auth_allows(value.as_deref()),
        })
    } else {
        Arc::new(MacAuth)
    };
    let keychain = Arc::new(Lazy {
        location: location_for(world, folder),
        opened: OnceLock::new(),
    });
    VaultBackend {
        store: Arc::new(KeychainStore {
            keychain: Arc::clone(&keychain),
            quiet: test,
        }),
        auth,
        board: Box::new(MacBoard {
            board: board_for(world),
        }),
        search: Some(Arc::new(SearchItems {
            keychain,
            label: search_import::SEARCH_LABEL,
            quiet: test,
        })),
    }
}

/// The keychain, opened by the first call that needs it. A test world's file keychain that will
/// not open keeps the world's passwords in memory instead, never in the login keychain.
struct Lazy {
    location: Location,
    opened: OnceLock<Opened>,
}

enum Opened {
    Keychain(Keychain),
    Memory(MemoryVault),
}

impl Lazy {
    fn get(&self) -> &Opened {
        self.opened
            .get_or_init(|| match Keychain::open(self.location.clone()) {
                Ok(kc) => Opened::Keychain(kc),
                Err(e) => {
                    crate::wiring::log(&format!(
                        "vault: the keychain could not be opened ({e}); passwords kept in memory"
                    ));
                    Opened::Memory(MemoryVault::default())
                }
            })
    }
}

/// The engine's error for a keychain's.
pub fn vault_error(e: KeychainError) -> VaultError {
    match e {
        KeychainError::NotFound => VaultError::NotFound,
        KeychainError::Denied => VaultError::Denied,
        KeychainError::WouldPrompt => VaultError::WouldPrompt,
        KeychainError::Unavailable => VaultError::Unavailable,
        KeychainError::Os(s) => VaultError::Os(s),
    }
}

fn kept_item(item: KeychainItem) -> KeptItem {
    KeptItem {
        site: item.site,
        user: item.user,
        last_used_s: item.last_used_s,
    }
}

/// `VaultStore` over the world's keychain. `quiet`: every read is quiet (a test world).
struct KeychainStore {
    keychain: Arc<Lazy>,
    quiet: bool,
}

impl VaultStore for KeychainStore {
    fn list(&self) -> Result<Vec<KeptItem>, VaultError> {
        match self.keychain.get() {
            Opened::Keychain(kc) => kc
                .list()
                .map(|items| items.into_iter().map(kept_item).collect())
                .map_err(vault_error),
            Opened::Memory(m) => m.list(),
        }
    }

    fn read(&self, site: &Site, user: &Username) -> Result<Secret, VaultError> {
        match self.keychain.get() {
            Opened::Keychain(kc) => kc.read(site, user, self.quiet).map_err(vault_error),
            Opened::Memory(m) => m.read(site, user),
        }
    }

    fn read_quiet(&self, site: &Site, user: &Username) -> Result<Secret, VaultError> {
        match self.keychain.get() {
            Opened::Keychain(kc) => kc.read(site, user, true).map_err(vault_error),
            Opened::Memory(m) => m.read_quiet(site, user),
        }
    }

    fn save(
        &self,
        site: &Site,
        user: &Username,
        secret: &Secret,
        last_used_s: Option<u64>,
    ) -> Result<(), VaultError> {
        match self.keychain.get() {
            Opened::Keychain(kc) => kc
                .save(site, user, secret, last_used_s)
                .map_err(vault_error),
            Opened::Memory(m) => m.save(site, user, secret, last_used_s),
        }
    }

    fn touch(&self, site: &Site, user: &Username, at_s: u64) -> Result<(), VaultError> {
        match self.keychain.get() {
            Opened::Keychain(kc) => kc.touch(site, user, at_s).map_err(vault_error),
            Opened::Memory(m) => m.touch(site, user, at_s),
        }
    }

    fn delete(&self, site: &Site, user: &Username) -> Result<(), VaultError> {
        match self.keychain.get() {
            Opened::Keychain(kc) => kc.delete(site, user).map_err(vault_error),
            Opened::Memory(m) => m.delete(site, user),
        }
    }
}

/// Search's items in the same keychain, under their own label.
struct SearchItems {
    keychain: Arc<Lazy>,
    label: &'static str,
    quiet: bool,
}

impl ForeignVault for SearchItems {
    fn list(&self) -> Result<Vec<KeptItem>, VaultError> {
        match self.keychain.get() {
            Opened::Keychain(kc) => search_import::items(kc, self.label)
                .map(|items| items.into_iter().map(kept_item).collect())
                .map_err(vault_error),
            Opened::Memory(_) => Ok(Vec::new()),
        }
    }

    fn read(&self, site: &Site, user: &Username) -> Result<Secret, VaultError> {
        match self.keychain.get() {
            Opened::Keychain(kc) => kc
                .read_labelled(self.label, site, user, self.quiet)
                .map_err(vault_error),
            Opened::Memory(_) => Err(VaultError::NotFound),
        }
    }
}

/// Touch ID, the watch or the Mac's password (the real world).
struct MacAuth;

impl Authenticator for MacAuth {
    fn prove(&self, reason: &str, done: Box<dyn FnOnce(bool) + Send>) {
        auth::prove(reason, move |answer| done(answer == AuthResult::Allowed));
    }
}

/// A test world's authenticator: `EMBLEM_TEST_AUTH`, read at launch. Nobody is asked.
struct TestAuth {
    allow: bool,
}

impl Authenticator for TestAuth {
    fn prove(&self, _reason: &str, done: Box<dyn FnOnce(bool) + Send>) {
        done(self.allow);
    }
}

/// A pasteboard (the person's, or a test world's named one). Main thread (the effects call it
/// there).
struct MacBoard {
    board: Board,
}

impl SecretBoard for MacBoard {
    fn put(&mut self, s: &Secret) -> Result<i64, VaultError> {
        pasteboard::put_concealed(&self.board, s).map_err(|_| VaultError::Unavailable)
    }

    fn change_count(&self) -> i64 {
        pasteboard::change_count(&self.board)
    }

    fn clear_if_unchanged(&mut self, count: i64) -> bool {
        pasteboard::clear_if_unchanged(&self.board, count)
    }
}

/// The saved items of a `MemoryVault`: the password and when it was last used, by site and user.
type Items = BTreeMap<(Site, Username), (Secret, Option<u64>)>;

/// Passwords in memory, for this run only: a test world whose file keychain would not open.
#[derive(Default)]
pub struct MemoryVault {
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
            let last = last_used_s.or_else(|| {
                items
                    .get(&(site.clone(), user.clone()))
                    .and_then(|(_, last)| *last)
            });
            items.insert(
                (site.clone(), user.clone()),
                (Secret::new(secret.expose().to_owned()), last),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn worlds() -> Vec<World> {
        vec![
            World::parse("t4z").unwrap(),
            World::parse("dev").unwrap(),
            World::parse("bench").unwrap(),
        ]
    }

    #[test]
    fn a_test_world_never_gets_the_login_keychain() {
        let folder = Path::new("/tmp/emblem-t4a-nowhere/Emblem (t4z)");
        for world in worlds() {
            match location_for(&world, folder) {
                Location::File { path, label } => {
                    assert_eq!(path, folder.join("vault").join("emblem-test.keychain-db"));
                    assert_eq!(label, "Emblem");
                }
                Location::Login { .. } => panic!("{world:?} got the login keychain"),
            }
            assert!(matches!(board_for(&world), Board::Named(_)), "{world:?}");
        }
        assert_eq!(
            board_for(&World::parse("t4z").unwrap()),
            Board::Named("app.emblem.test.t4z".to_owned())
        );
    }

    #[test]
    fn the_real_world_gets_the_login_keychain_and_the_clipboard() {
        assert_eq!(
            location_for(&World::Real, Path::new("/nowhere")),
            Location::Login {
                label: "Emblem".to_owned()
            }
        );
        assert_eq!(board_for(&World::Real), Board::General);
    }

    #[test]
    fn test_auth_allows_only_allow() {
        assert!(test_auth_allows(Some("allow")));
        for no in [
            None,
            Some(""),
            Some("deny"),
            Some("ALLOW"),
            Some("yes"),
            Some("allow "),
        ] {
            assert!(!test_auth_allows(no), "{no:?}");
        }
        let said = Arc::new(Mutex::new(None));
        let into = Arc::clone(&said);
        TestAuth { allow: false }
            .prove("test", Box::new(move |ok| *into.lock().unwrap() = Some(ok)));
        assert_eq!(*said.lock().unwrap(), Some(false));
    }

    #[test]
    fn keychain_errors_keep_their_meaning() {
        assert_eq!(vault_error(KeychainError::NotFound), VaultError::NotFound);
        assert_eq!(vault_error(KeychainError::Denied), VaultError::Denied);
        assert_eq!(
            vault_error(KeychainError::WouldPrompt),
            VaultError::WouldPrompt
        );
        assert_eq!(vault_error(KeychainError::Os(-1)), VaultError::Os(-1));
    }

    #[test]
    fn the_memory_vault_keeps_what_it_is_given() {
        let v = MemoryVault::default();
        let site = Site::parse("https://example.com").unwrap();
        let user = Username::new("t4-user").unwrap();
        let pass = Secret::new("Throwaway-Pass-1".to_owned());
        v.save(&site, &user, &pass, Some(3)).unwrap();
        v.save(&site, &user, &pass, None).unwrap();
        assert_eq!(v.list().unwrap()[0].last_used_s, Some(3), "kept on update");
        assert!(v.read(&site, &user).unwrap().same_as(&pass));
        v.touch(&site, &user, 7).unwrap();
        assert_eq!(v.list().unwrap()[0].last_used_s, Some(7));
        v.delete(&site, &user).unwrap();
        assert_eq!(
            v.read_quiet(&site, &user).unwrap_err(),
            VaultError::NotFound
        );
    }
}
