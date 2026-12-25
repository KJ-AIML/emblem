//! Where this world's passwords are kept (P4 decisions 3, 4 and 17): the store, the authenticator
//! and the clipboard, each the engine's port trait over `emblem-sys-mac`.
//!
//! - **The real world:** the login keychain (`Location::Login { label: "Emblem" }`), Touch ID or the
//!   Mac's password (`auth::prove`), and the person's clipboard (`Board::General`).
//! - **Every test world** (`--world NAME`, `dev`, the bench bundle): a file keychain in the world's
//!   own folder (`<folder>/vault/emblem-test.keychain-db`: making it leaves the user's keychain
//!   search list as it was, measured by the live suite), read only quietly (a test world never
//!   shows a prompt), under a label of the world's own (`Emblem (test <world>)`, `label_for`: never
//!   the real `Emblem`); `EMBLEM_TEST_AUTH` read once at launch (`allow` allows, `unavailable` is
//!   a Mac that can't ask, anything else denies); and the named pasteboard `app.emblem.test.<world>`. A test world NEVER gets the login
//!   keychain (R9): if its file keychain cannot be opened, it keeps its passwords in memory.
//!
//! A keychain call may block (a real-world read can show the system's prompt), so the app makes
//! every store call on GPUI's background executor (`effects`); the main thread never waits on one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::platform::sys::auth::{self, AuthResult};
use crate::platform::sys::keychain::{self, Keychain, KeychainError, KeychainItem, Location};
use crate::platform::sys::pasteboard::{self, Board};
use crate::platform::sys::search_import;
use emblem_domain::vault::Site;
use emblem_engine::{
    Authenticator, KeptItem, Proof, SaveMode, SecretBoard, VaultError, VaultStore,
};
use emblem_primitives::{Secret, Username, World};

/// The environment switch of a test world's authenticator: `allow`, `unavailable` (a Mac that
/// can't ask), or anything else (deny).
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

/// The label (and so the security domain: `keychain` names Emblem's own items by both) of
/// `world`'s items: `Emblem` for the real world only; a test world's own `Emblem (test <world>)`
/// (V-M3, R9 in depth). A test world's queries are kept in its file keychain by the search list;
/// if one ever escaped it, its label would still match none of the owner's real items.
pub fn label_for(world: &World) -> String {
    match world {
        World::Real => keychain::LABEL.to_owned(),
        World::Named(name) => format!("{} (test {})", keychain::LABEL, name.as_str()),
    }
}

/// The label of Search's items `world` imports: `Search` for the real world only; a test world's
/// own `Search (test <world>)` (V-M3, as `label_for`).
pub fn search_label_for(world: &World) -> String {
    match world {
        World::Real => search_import::SEARCH_LABEL.to_owned(),
        World::Named(name) => format!("{} (test {})", search_import::SEARCH_LABEL, name.as_str()),
    }
}

/// The keychain `world` uses, whose folder is `folder`: the login keychain for the real world,
/// the world's own file keychain for every other, each with `label_for` its world. Never `Login`
/// for a test world.
pub fn location_for(world: &World, folder: &Path) -> Location {
    let label = label_for(world);
    match world {
        World::Real => Location::Login { label },
        World::Named(_) => Location::File {
            path: file_keychain_path(folder),
            label,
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

/// What a test world's authenticator answers: `Allowed` only for `EMBLEM_TEST_AUTH=allow`,
/// `NotPossible` for `unavailable` (MCP 3e-ii: a Mac that can't ask), `Denied` for anything else.
pub fn test_auth_answer(value: Option<&str>) -> Proof {
    match value {
        Some("allow") => Proof::Allowed,
        Some("unavailable") => Proof::NotPossible,
        _ => Proof::Denied,
    }
}

/// Which authenticator a world gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    /// Touch ID, the watch or the Mac's password (`auth::prove`): the real world, always.
    Mac,
    /// A test world's: `EMBLEM_TEST_AUTH`, nobody asked.
    Test { answer: Proof },
}

/// The authenticator `world` gets. `env` reads `EMBLEM_TEST_AUTH`, and is called for a test world
/// only: the real world's is the real one whatever the environment says.
pub fn auth_kind(world: &World, env: impl FnOnce() -> Option<String>) -> AuthKind {
    match world {
        World::Real => AuthKind::Mac,
        World::Named(_) => AuthKind::Test {
            answer: test_auth_answer(env().as_deref()),
        },
    }
}

/// The backend of `world`, whose folder is `folder` (see the module docs). Nothing is opened
/// here: the keychain is opened by the first call that needs it (with the `passwords` flag off
/// there is none, so a launch makes no keychain call at all).
pub fn for_world(world: &World, folder: &Path) -> VaultBackend {
    let test = !matches!(world, World::Real);
    let auth: Arc<dyn Authenticator> = match auth_kind(world, || std::env::var(TEST_AUTH_ENV).ok())
    {
        AuthKind::Mac => Arc::new(MacAuth),
        AuthKind::Test { answer } => Arc::new(TestAuth { answer }),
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
            label: search_label_for(world),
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
        KeychainError::Duplicate => VaultError::Duplicate,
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
        mode: SaveMode,
    ) -> Result<(), VaultError> {
        match self.keychain.get() {
            Opened::Keychain(kc) => match mode {
                SaveMode::AddOnly => kc.add(site, user, secret, last_used_s),
                SaveMode::Replace => kc.replace(site, user, secret, last_used_s),
            }
            .map_err(vault_error),
            Opened::Memory(m) => m.save(site, user, secret, last_used_s, mode),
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
    label: String,
    quiet: bool,
}

impl ForeignVault for SearchItems {
    fn list(&self) -> Result<Vec<KeptItem>, VaultError> {
        match self.keychain.get() {
            Opened::Keychain(kc) => search_import::items(kc, &self.label)
                .map(|items| items.into_iter().map(kept_item).collect())
                .map_err(vault_error),
            Opened::Memory(_) => Ok(Vec::new()),
        }
    }

    fn read(&self, site: &Site, user: &Username) -> Result<Secret, VaultError> {
        match self.keychain.get() {
            Opened::Keychain(kc) => kc
                .read_labelled(&self.label, site, user, self.quiet)
                .map_err(vault_error),
            Opened::Memory(_) => Err(VaultError::NotFound),
        }
    }
}

/// Touch ID, the watch or the Mac's password; on Windows, Windows Hello or the Windows password (the
/// real world).
struct MacAuth;

impl Authenticator for MacAuth {
    fn authenticate(&self, reason: &str, done: Box<dyn FnOnce(Proof) + Send>) {
        auth::prove(reason, move |answer| done(proof_of(answer)));
    }
}

/// The engine's word for what the system's sheet answered.
fn proof_of(answer: AuthResult) -> Proof {
    match answer {
        AuthResult::Allowed => Proof::Allowed,
        AuthResult::Denied => Proof::Denied,
        AuthResult::NotPossible => Proof::NotPossible,
    }
}

/// A test world's authenticator: `EMBLEM_TEST_AUTH`, read at launch. Nobody is asked.
struct TestAuth {
    answer: Proof,
}

impl Authenticator for TestAuth {
    fn authenticate(&self, _reason: &str, done: Box<dyn FnOnce(Proof) + Send>) {
        done(self.answer);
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
        mode: SaveMode,
    ) -> Result<(), VaultError> {
        self.with(|items| {
            let key = (site.clone(), user.clone());
            if mode == SaveMode::AddOnly && items.contains_key(&key) {
                return Err(VaultError::Duplicate);
            }
            let last = last_used_s.or_else(|| items.get(&key).and_then(|(_, last)| *last));
            items.insert(key, (Secret::new(secret.expose().to_owned()), last));
            Ok(())
        })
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
                    assert_ne!(
                        label,
                        keychain::LABEL,
                        "{world:?}: never the real label (V-M3)"
                    );
                    assert_eq!(label, label_for(&world));
                    assert_ne!(search_label_for(&world), search_import::SEARCH_LABEL);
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
        assert_eq!(label_for(&World::Real), "Emblem");
        assert_eq!(search_label_for(&World::Real), "Search");
    }

    /// V-M3: each test world has a label of its own, the real one's never.
    #[test]
    fn each_test_world_labels_its_items_as_its_own() {
        let t4z = World::parse("t4z").unwrap();
        assert_eq!(label_for(&t4z), "Emblem (test t4z)");
        assert_eq!(search_label_for(&t4z), "Search (test t4z)");
        assert_eq!(
            label_for(&World::parse("dev").unwrap()),
            "Emblem (test dev)"
        );
        assert_ne!(
            label_for(&World::parse("bench").unwrap()),
            label_for(&World::parse("dev").unwrap())
        );
    }

    /// The real world's authenticator is the real one, and `EMBLEM_TEST_AUTH` is never even read
    /// for it (Task M survivor: the test and real branches of `for_world` swapped).
    #[test]
    fn the_real_world_always_gets_the_real_authenticator() {
        let read = std::cell::Cell::new(false);
        let kind = auth_kind(&World::Real, || {
            read.set(true);
            Some("allow".to_owned())
        });
        assert_eq!(kind, AuthKind::Mac);
        assert!(
            !read.get(),
            "the environment is not read for the real world"
        );
        for world in worlds() {
            assert_eq!(
                auth_kind(&world, || Some("allow".to_owned())),
                AuthKind::Test {
                    answer: Proof::Allowed
                },
                "{world:?}"
            );
            assert_eq!(
                auth_kind(&world, || None),
                AuthKind::Test {
                    answer: Proof::Denied
                }
            );
            assert_eq!(
                auth_kind(&world, || Some("yes".to_owned())),
                AuthKind::Test {
                    answer: Proof::Denied
                }
            );
        }
    }

    #[test]
    fn test_auth_allows_only_allow() {
        assert_eq!(test_auth_answer(Some("allow")), Proof::Allowed);
        // MCP 3e-ii: a test world can play a Mac that can't ask.
        assert_eq!(test_auth_answer(Some("unavailable")), Proof::NotPossible);
        for no in [
            None,
            Some(""),
            Some("deny"),
            Some("ALLOW"),
            Some("yes"),
            Some("allow "),
            Some("Unavailable"),
        ] {
            assert_eq!(test_auth_answer(no), Proof::Denied, "{no:?}");
        }
        let said = Arc::new(Mutex::new(None));
        let into = Arc::clone(&said);
        TestAuth {
            answer: Proof::Denied,
        }
        .prove("test", Box::new(move |ok| *into.lock().unwrap() = Some(ok)));
        assert_eq!(*said.lock().unwrap(), Some(false));
        // `unavailable` is a no to the vault, and the whole answer to `authenticate`.
        let said = Arc::new(Mutex::new(None));
        let into = Arc::clone(&said);
        TestAuth {
            answer: Proof::NotPossible,
        }
        .authenticate("test", Box::new(move |p| *into.lock().unwrap() = Some(p)));
        assert_eq!(*said.lock().unwrap(), Some(Proof::NotPossible));
        // The system sheet's three answers keep their meaning.
        assert_eq!(proof_of(AuthResult::Allowed), Proof::Allowed);
        assert_eq!(proof_of(AuthResult::Denied), Proof::Denied);
        assert_eq!(proof_of(AuthResult::NotPossible), Proof::NotPossible);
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
        assert_eq!(vault_error(KeychainError::Duplicate), VaultError::Duplicate);
    }

    #[test]
    fn the_memory_vault_keeps_what_it_is_given() {
        let v = MemoryVault::default();
        let site = Site::parse("https://example.com").unwrap();
        let user = Username::new("t4-user").unwrap();
        let pass = Secret::new("Throwaway-Pass-1".to_owned());
        v.save(&site, &user, &pass, Some(3), SaveMode::AddOnly)
            .unwrap();
        assert_eq!(
            v.save(
                &site,
                &user,
                &Secret::new("Throwaway-Pass-9".to_owned()),
                Some(4),
                SaveMode::AddOnly
            ),
            Err(VaultError::Duplicate),
            "an add never overwrites (V-M4)"
        );
        assert!(v.read(&site, &user).unwrap().same_as(&pass));
        v.save(&site, &user, &pass, None, SaveMode::Replace)
            .unwrap();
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
