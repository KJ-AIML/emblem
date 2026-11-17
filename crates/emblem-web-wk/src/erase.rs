//! Erasing a data store (P5): `Effect::EraseStore { key }`, the data of a deleted space that was
//! signed out of everything, or of a deleted profile's stores.
//!
//! **The data goes at once.** When the engine holds the store of the key it is emptied
//! (`removeDataOfTypes:` all types, since the dawn of time: cookies, sign-ins, local storage,
//! caches), and again 2 seconds later for what its closing views were still writing (the store is
//! held until then). This works while the store is in use.
//!
//! **The store itself goes when WebKit lets it.** WebKit removes a persistent store by identifier
//! (`removeDataStoreForIdentifier:completionHandler:`) and refuses ("Data store is in use") while
//! any web view uses it, and, measured here and found by Search before: for the rest of the run
//! once any view has used it, however closed its tabs are and even with the engine gone (WebKit's
//! own process caches keep the store; 40 s later it still refused). A store no view of this run
//! used is removed at once. So an erase is a chain of tries at **0, 3 and 15 seconds** after the
//! effect (`wait_before`), each started by a one-shot `NSTimer` on the main run loop (the mechanism
//! of `download`'s progress timer; no thread), and the outcome of the chain is one line in the log
//! (`wk::report`: a log line, never an `ErrorCode::Internal`: a store that cannot be removed yet
//! is not a bug).
//!
//! **The next launch tries once more.** The key is written to `pending-erase.txt` in the world's
//! folder *before* the first try and taken out when WebKit says it is gone, so a quit or a crash
//! in between, or three refusals, leave it there. [`Erasures::new`] reads the file and
//! [`Erasures::retry_at_launch`] tries each key once, before any view is made (so nothing of the
//! new run holds the store): that is the last try, whatever its answer (the line is dropped and the
//! outcome logged), so a store that WebKit cannot remove is not tried at every launch for ever.
//! One line per key, its `StoreKey::text`; a line that is not a key (damaged, from a newer build,
//! `world`) is skipped and gone at the next write. The file is read to at most 64 KiB.
//!
//! **A key a view is made on again is not erased** (`Erasures::cancel`): the engine asked for a
//! store of that key after the effect, so the key is wanted (space ids can be reused after a
//! delete), and removing a store that is in use again would lose the new space's sign-ins. Its data
//! was emptied already; only the removal of the identifier is given up.
//!
//! `StoreKey::World` is refused: the world's own store is never erased this way.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};
use std::time::Duration;

use block2::RcBlock;
use emblem_engine::WebError;
use emblem_primitives::{ProfileId, SpaceId, StoreKey, World};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSTimer};
use objc2_web_kit::WKWebsiteDataStore;

use crate::{config, wk};

/// The file of the keys still to erase, in the world's folder.
pub const PENDING_FILE: &str = "pending-erase.txt";

/// When each try is made, in seconds after the effect.
const SCHEDULE_SECS: [u64; 3] = [0, 3, 15];

/// How much of the file is read: it holds a few short lines.
const MAX_FILE_BYTES: u64 = 64 * 1024;

/// How many keys the file may hold (the rest are dropped).
const MAX_KEYS: usize = 256;

/// How long after the first emptying of a store it is emptied again.
const EMPTY_AGAIN: Duration = Duration::from_secs(2);

/// How long to wait after try `attempt - 1` before try `attempt` (0, 1, 2), so that the tries fall
/// at 0, 3 and 15 seconds after the effect: 0 s, 3 s and 12 s. `None` after the last.
pub(crate) fn wait_before(attempt: usize) -> Option<Duration> {
    let at = *SCHEDULE_SECS.get(attempt)?;
    let before = attempt
        .checked_sub(1)
        .and_then(|previous| SCHEDULE_SECS.get(previous))
        .copied()
        .unwrap_or(0);
    Some(Duration::from_secs(at.saturating_sub(before)))
}

/// The key a line of the file names: its `StoreKey::text` exactly (`profile:p2`, `space:p2:3`).
/// Anything else, `world` and a spelling `text` would not give (`space:p2:03`) included, is `None`.
pub(crate) fn parse_key(line: &str) -> Option<StoreKey> {
    let key = if let Some(profile) = line.strip_prefix("profile:") {
        StoreKey::Profile(ProfileId::parse(profile).ok()?)
    } else {
        let (profile, space) = line.strip_prefix("space:")?.rsplit_once(':')?;
        StoreKey::Space(
            ProfileId::parse(profile).ok()?,
            SpaceId::from_raw(space.parse().ok()?),
        )
    };
    (key.text() == line).then_some(key)
}

/// The keys of a file's text, in order, each once; a line that is not a key is skipped.
pub(crate) fn parse_pending(text: &str) -> Vec<StoreKey> {
    let mut keys: Vec<StoreKey> = Vec::new();
    for key in text.lines().filter_map(parse_key) {
        if keys.len() < MAX_KEYS && !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// The text of a file that lists `keys`: one `StoreKey::text` per line.
pub(crate) fn render_pending(keys: &[StoreKey]) -> String {
    keys.iter().map(|key| format!("{}\n", key.text())).collect()
}

/// The keys listed in `<dir>/pending-erase.txt`; none when there is no such file or it cannot be
/// read.
pub(crate) fn read_pending(dir: &Path) -> Vec<StoreKey> {
    let Ok(file) = std::fs::File::open(dir.join(PENDING_FILE)) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    if file.take(MAX_FILE_BYTES).read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    parse_pending(&String::from_utf8_lossy(&bytes))
}

/// Writes `keys` to `<dir>/pending-erase.txt` (a new file renamed onto it); an empty list removes
/// the file.
pub(crate) fn write_pending(dir: &Path, keys: &[StoreKey]) -> io::Result<()> {
    let path = dir.join(PENDING_FILE);
    if keys.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let tmp = dir.join(format!(".{PENDING_FILE}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, render_pending(keys))?;
    let renamed = std::fs::rename(&tmp, &path);
    if renamed.is_err() {
        let _cleanup = std::fs::remove_file(&tmp);
    }
    renamed
}

#[derive(Default)]
struct State {
    /// The keys still to erase, in the file.
    pending: Vec<StoreKey>,
    /// The chain of tries running for a key, by its number: a try or a timer of an older chain
    /// (the key was erased again, or wanted again) finds it changed and does nothing.
    active: HashMap<StoreKey, u64>,
    next_chain: u64,
    tries: u64,
    erased: u64,
    emptied: u64,
}

/// What the erases did so far. For tests and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EraseCounts {
    /// How many times WebKit was asked to remove a store by identifier.
    pub tries: u64,
    /// How many stores it removed (by identifier).
    pub erased: u64,
    /// How many times it was asked to empty a store held by the engine, and said it had.
    pub emptied: u64,
}

/// The erases of one engine (see the module docs).
pub(crate) struct Erasures {
    mtm: MainThreadMarker,
    world: World,
    dir: PathBuf,
    /// A data store that exists while any removal runs (`config::remove_store`): the world's.
    anchor: Retained<WKWebsiteDataStore>,
    state: RefCell<State>,
    me: Weak<Erasures>,
}

impl Erasures {
    /// The erases of `world`, whose folder is `dir`: the keys the last run left in
    /// `pending-erase.txt` are read (and tried by `retry_at_launch`). `anchor` is the world's data
    /// store, made already (see `config::remove_store`).
    pub(crate) fn new(
        mtm: MainThreadMarker,
        world: &World,
        dir: &Path,
        anchor: Retained<WKWebsiteDataStore>,
    ) -> Rc<Erasures> {
        let pending = read_pending(dir);
        Rc::new_cyclic(|me| Erasures {
            mtm,
            world: world.clone(),
            dir: dir.to_path_buf(),
            anchor,
            state: RefCell::new(State {
                pending,
                ..State::default()
            }),
            me: me.clone(),
        })
    }

    /// The one try at the next launch, for each key the last run left (see the module docs).
    pub(crate) fn retry_at_launch(&self) {
        let keys = self
            .state
            .try_borrow()
            .map(|s| s.pending.clone())
            .unwrap_or_default();
        for key in keys {
            let Some(id) = config::key_store_id(&self.world, &key) else {
                self.forget(&key);
                continue;
            };
            let me = self.me.clone();
            let named = key.clone();
            let asked = config::remove_store(
                &self.anchor,
                &id,
                move |reason| {
                    if let Some(me) = me.upgrade() {
                        me.launched(&named, reason);
                    }
                },
                self.mtm,
            );
            self.count_try();
            if let Err(why) = asked {
                wk::report(&format!(
                    "data store {}: not erased at launch: {why}",
                    key.text()
                ));
            }
        }
    }

    /// `Effect::EraseStore`: `store` (the engine's store of the key, if it had one) is emptied now
    /// and again in 2 seconds; the key is written to the file, and the first try to remove the
    /// store is made now; the next ones follow at 3 and 15 seconds unless WebKit has removed it by
    /// then. `Err` for `StoreKey::World` and on a WebKit that cannot remove a store.
    pub(crate) fn start(
        &self,
        key: &StoreKey,
        store: Option<Retained<WKWebsiteDataStore>>,
    ) -> Result<(), WebError> {
        if matches!(key, StoreKey::World) {
            return Err(WebError::new("the world's own data store is never erased"));
        }
        if let Some(store) = store {
            self.empty(&store);
            // Held until then: what the closing views were still writing goes too.
            self.after(EMPTY_AGAIN, {
                let me = self.me.clone();
                move || {
                    if let Some(me) = me.upgrade() {
                        me.empty(&store);
                    }
                }
            });
        }
        let chain = {
            let mut state = self
                .state
                .try_borrow_mut()
                .map_err(|_| WebError::new("the erase list is busy"))?;
            if !state.pending.contains(key) {
                state.pending.push(key.clone());
            }
            state.next_chain = state.next_chain.saturating_add(1);
            let chain = state.next_chain;
            state.active.insert(key.clone(), chain);
            chain
        };
        self.save();
        if let Err(why) = self.attempt(key, chain, 0) {
            self.forget(key);
            return Err(why);
        }
        Ok(())
    }

    /// A view is about to be made on `key`: it is wanted, so it is no longer to be erased (see the
    /// module docs). Does nothing for a key that is not listed.
    pub(crate) fn cancel(&self, key: &StoreKey) {
        let listed = self
            .state
            .try_borrow()
            .is_ok_and(|s| s.pending.contains(key));
        if listed {
            self.forget(key);
            wk::report(&format!(
                "data store {} is in use again: its erase is cancelled",
                key.text()
            ));
        }
    }

    /// The keys still to erase, in order. For tests and diagnostics.
    pub(crate) fn pending(&self) -> Vec<StoreKey> {
        self.state
            .try_borrow()
            .map(|s| s.pending.clone())
            .unwrap_or_default()
    }

    /// What the erases did so far. For tests and diagnostics.
    pub(crate) fn counts(&self) -> EraseCounts {
        self.state.try_borrow().map_or(
            EraseCounts {
                tries: 0,
                erased: 0,
                emptied: 0,
            },
            |s| EraseCounts {
                tries: s.tries,
                erased: s.erased,
                emptied: s.emptied,
            },
        )
    }

    /// Asks WebKit to empty `store`; the count of those it did goes up when it says so.
    fn empty(&self, store: &WKWebsiteDataStore) {
        let me = self.me.clone();
        config::empty_store(
            store,
            move || {
                if let Some(me) = me.upgrade()
                    && let Ok(mut state) = me.state.try_borrow_mut()
                {
                    state.emptied = state.emptied.saturating_add(1);
                }
            },
            self.mtm,
        );
    }

    /// Does `chain` still run for `key`?
    fn current(&self, key: &StoreKey, chain: u64) -> bool {
        self.state
            .try_borrow()
            .is_ok_and(|s| s.active.get(key) == Some(&chain))
    }

    fn count_try(&self) {
        if let Ok(mut state) = self.state.try_borrow_mut() {
            state.tries = state.tries.saturating_add(1);
        }
    }

    /// Writes the list to the file (a failure is logged: the erase itself goes on).
    fn save(&self) {
        let keys = self.pending();
        if let Err(e) = write_pending(&self.dir, &keys) {
            wk::report(&format!("cannot write {PENDING_FILE}: {e}"));
        }
    }

    /// Takes `key` out of the list and out of the running chains.
    fn forget(&self, key: &StoreKey) {
        if let Ok(mut state) = self.state.try_borrow_mut() {
            state.pending.retain(|k| k != key);
            state.active.remove(key);
        }
        self.save();
    }

    /// Try number `n` (0, 1, 2) of chain `chain` for `key`: WebKit is asked, and `attempted`
    /// hears the answer.
    fn attempt(&self, key: &StoreKey, chain: u64, n: usize) -> Result<(), WebError> {
        if !self.current(key, chain) {
            return Ok(());
        }
        let id = config::key_store_id(&self.world, key)
            .ok_or_else(|| WebError::new("the world's own data store is never erased"))?;
        let me = self.me.clone();
        let named = key.clone();
        self.count_try();
        config::remove_store(
            &self.anchor,
            &id,
            move |reason| {
                if let Some(me) = me.upgrade() {
                    me.attempted(&named, chain, n, reason);
                }
            },
            self.mtm,
        )
    }

    /// WebKit answered try `n`: `None` is done; a reason is a refusal (the store is in use), and
    /// the next try is timed, or the chain ends and the key stays in the file for the next launch.
    fn attempted(&self, key: &StoreKey, chain: u64, n: usize, reason: Option<String>) {
        if !self.current(key, chain) {
            return;
        }
        let Some(reason) = reason else {
            if let Ok(mut state) = self.state.try_borrow_mut() {
                state.erased = state.erased.saturating_add(1);
            }
            self.forget(key);
            wk::report(&format!(
                "erased data store {} (try {} of {})",
                key.text(),
                n.saturating_add(1),
                SCHEDULE_SECS.len()
            ));
            return;
        };
        let Some(delay) = wait_before(n.saturating_add(1)) else {
            if let Ok(mut state) = self.state.try_borrow_mut() {
                state.active.remove(key);
            }
            wk::report(&format!(
                "could not erase data store {}: {reason}; it stays listed in {PENDING_FILE} for \
                 the next launch",
                key.text()
            ));
            return;
        };
        let me = self.me.clone();
        let named = key.clone();
        self.after(delay, move || {
            let Some(me) = me.upgrade() else { return };
            if let Err(why) = me.attempt(&named, chain, n.saturating_add(1)) {
                wk::report(&format!("data store {}: cannot erase: {why}", named.text()));
            }
        });
    }

    /// The launch try of `key` is over: it is dropped from the list whatever the answer, unless a
    /// chain of the running session took the key over.
    fn launched(&self, key: &StoreKey, reason: Option<String>) {
        let taken_over = self
            .state
            .try_borrow()
            .is_ok_and(|s| s.active.contains_key(key));
        if taken_over {
            return;
        }
        match reason {
            None => {
                if let Ok(mut state) = self.state.try_borrow_mut() {
                    state.erased = state.erased.saturating_add(1);
                }
                wk::report(&format!("erased data store {} at launch", key.text()));
            }
            Some(reason) => wk::report(&format!(
                "could not erase data store {} at launch: {reason}; given up",
                key.text()
            )),
        }
        self.forget(key);
    }

    /// Runs `run` once, on the main thread, after `delay`.
    fn after(&self, delay: Duration, run: impl Fn() + 'static) {
        let tick = RcBlock::new(move |_timer: NonNull<NSTimer>| {
            wk::guard(&run);
        });
        // SAFETY: the timer is made and added on the main thread's run loop (`self.mtm` proves we
        // are on it), so its block, which holds a weak reference only, is called there; the run
        // loop keeps the timer until it has fired once.
        unsafe {
            let timer =
                NSTimer::timerWithTimeInterval_repeats_block(delay.as_secs_f64(), false, &tick);
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: &str) -> StoreKey {
        StoreKey::Profile(ProfileId::parse(id).unwrap())
    }

    fn space(profile: &str, n: u64) -> StoreKey {
        StoreKey::Space(ProfileId::parse(profile).unwrap(), SpaceId::from_raw(n))
    }

    #[test]
    fn the_tries_fall_at_0_3_and_15_seconds_and_then_stop() {
        let waits: Vec<Option<u64>> = (0..5)
            .map(|n| wait_before(n).map(|d| d.as_secs()))
            .collect();
        assert_eq!(waits, [Some(0), Some(3), Some(12), None, None]);
        let total: u64 = waits.iter().flatten().sum();
        assert_eq!(total, 15, "the last try is 15 s after the effect");
    }

    #[test]
    fn a_key_line_is_exactly_the_text_of_a_key() {
        for key in [
            profile("p2"),
            profile("personal"),
            space("p2", 3),
            space("personal", 1),
            space("a-b", u64::MAX),
        ] {
            assert_eq!(parse_key(&key.text()), Some(key.clone()), "{key:?}");
        }
        for bad in [
            "",
            "world",
            "profile:",
            "profile:P2",
            "profile:a b",
            "profile:p2 ",
            " profile:p2",
            "space:p2",
            "space:p2:",
            "space:p2:x",
            "space:p2:03",
            "space:p2:+3",
            "space:p2:-1",
            "space:p2:18446744073709551616",
            "space::3",
            "space:P2:3",
            "profile:p2:3",
            "Profile:p2",
            "\u{0}",
        ] {
            assert_eq!(parse_key(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_file_is_read_line_by_line_skipping_what_is_not_a_key() {
        let text = "profile:p2\r\ngarbage\n\nworld\nspace:p2:3\nprofile:p2\n\u{feff}profile:p3\n\
                    space:p2:03\nspace:p3:1";
        assert_eq!(
            parse_pending(text),
            [profile("p2"), space("p2", 3), space("p3", 1)],
            "in order, once each; the damaged lines and `world` skipped"
        );
        assert_eq!(parse_pending(""), []);
        assert_eq!(parse_pending("\n\n"), []);
        assert_eq!(
            parse_pending(&"x".repeat(10_000)),
            [],
            "one long line of junk"
        );
    }

    /// R5: whatever a file lists, WebKit is asked to remove a valid store identifier that is not
    /// the world's own store (never the all-zero one it refuses, never the store the engine
    /// stands on).
    #[test]
    fn a_listed_key_is_never_the_worlds_own_store() {
        let text = "profile:personal\nprofile:p2\nspace:personal:1\nspace:p2:0\n\
                    space:a-b:18446744073709551615\nprofile:t1\nprofile:@real\nprofile:world\n";
        let keys = parse_pending(text);
        assert!(keys.len() >= 6, "{keys:?}");
        for world in [
            World::Real,
            World::parse("t1").unwrap(),
            World::parse("world").unwrap(),
        ] {
            let own = config::key_store_id(&world, &StoreKey::World);
            for key in &keys {
                let id = config::key_store_id(&world, key).expect("a listed key has an identifier");
                assert_ne!(id, [0; 16], "{key:?}");
                assert_ne!(Some(id), own, "{world:?} {key:?}");
                assert_ne!(id, config::world_namespace(&world), "{world:?} {key:?}");
            }
        }
        // `world` itself is not a line that parses, so it cannot name the world's store.
        assert_eq!(parse_key("world"), None);
    }

    #[test]
    fn the_list_is_capped() {
        let text: String = (0..MAX_KEYS + 50)
            .map(|n| format!("space:p2:{n}\n"))
            .collect();
        assert_eq!(parse_pending(&text).len(), MAX_KEYS);
    }

    #[test]
    fn render_and_parse_round_trip() {
        let keys = [profile("p2"), space("p2", 3), space("personal", 2)];
        let text = render_pending(&keys);
        assert_eq!(text, "profile:p2\nspace:p2:3\nspace:personal:2\n");
        assert_eq!(parse_pending(&text), keys);
        assert_eq!(render_pending(&[]), "");
    }

    #[test]
    fn the_file_is_written_read_and_removed_with_its_list() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_pending(dir.path()), [], "no file, no keys");
        write_pending(dir.path(), &[]).unwrap(); // nothing to remove: fine
        let keys = [space("p2", 3), profile("p2")];
        write_pending(dir.path(), &keys).unwrap();
        assert_eq!(read_pending(dir.path()), keys);
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, [PENDING_FILE], "no temp file left");
        write_pending(dir.path(), &[profile("p2")]).unwrap();
        assert_eq!(read_pending(dir.path()), [profile("p2")]);
        write_pending(dir.path(), &[]).unwrap();
        assert!(!dir.path().join(PENDING_FILE).exists());
    }

    #[test]
    fn a_damaged_file_is_read_as_far_as_it_makes_sense() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(PENDING_FILE),
            b"profile:p2\n\xff\xfe\nspace:p2:3\n",
        )
        .unwrap();
        assert_eq!(read_pending(dir.path()), [profile("p2"), space("p2", 3)]);
        // Past the read cap, nothing after it is looked at.
        let mut big = b"profile:p2\n".to_vec();
        big.resize(usize::try_from(MAX_FILE_BYTES).unwrap(), b'\n');
        big.extend_from_slice(b"profile:p3\n");
        std::fs::write(dir.path().join(PENDING_FILE), big).unwrap();
        assert_eq!(read_pending(dir.path()), [profile("p2")]);
    }
}
