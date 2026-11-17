//! The data stores of an engine (P5, spaces and profiles): one `WKWebsiteDataStore` per
//! [`StoreKey`], and never two objects for one key.
//!
//! WebKit shares a web content process per store *object*: two objects for one identifier would
//! split a space's pages over two processes with two cookie jars in memory, writing one folder.
//! So the engine asks [`Stores::get`] for every view's store, and the first ask for a key makes
//! it (`config::key_store`); every later one gets that object. `StoreKey::World` is made when the
//! engine is, so a WebKit that cannot give a test world its own store fails there, as before.
//!
//! The map itself ([`Registry`]) knows nothing of WebKit, so "one object per key" is unit tested
//! with plain values; the live suite checks it with real stores.

use std::collections::HashMap;

use emblem_engine::WebError;
use emblem_primitives::{StoreKey, World};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_web_kit::WKWebsiteDataStore;

use crate::config;

/// One value per key: the first `get_or_make` of a key makes its value, the later ones clone it.
#[derive(Debug)]
pub(crate) struct Registry<V> {
    by_key: HashMap<StoreKey, V>,
}

impl<V: Clone> Registry<V> {
    pub(crate) fn new() -> Registry<V> {
        Registry {
            by_key: HashMap::new(),
        }
    }

    /// The value of `key`, made by `make` the first time. A `make` that fails leaves nothing
    /// behind, so the next ask tries again.
    pub(crate) fn get_or_make(
        &mut self,
        key: &StoreKey,
        make: impl FnOnce() -> Result<V, WebError>,
    ) -> Result<V, WebError> {
        if let Some(value) = self.by_key.get(key) {
            return Ok(value.clone());
        }
        let value = make()?;
        self.by_key.insert(key.clone(), value.clone());
        Ok(value)
    }

    /// The value of `key` if it was made.
    pub(crate) fn get(&self, key: &StoreKey) -> Option<&V> {
        self.by_key.get(key)
    }

    /// Forgets the value of `key` and hands it back, so the next ask makes a new one.
    pub(crate) fn remove(&mut self, key: &StoreKey) -> Option<V> {
        self.by_key.remove(key)
    }

    /// How many values were made and not forgotten.
    pub(crate) fn len(&self) -> usize {
        self.by_key.len()
    }
}

/// The persistent data stores of one engine, by key (see the module docs).
pub(crate) struct Stores {
    world: World,
    mtm: MainThreadMarker,
    registry: Registry<Retained<WKWebsiteDataStore>>,
    /// `StoreKey::World`'s store, always made (also the registry's entry for the key).
    world_store: Retained<WKWebsiteDataStore>,
}

impl Stores {
    /// The stores of `world`, with its own already made. Fails when this WebKit cannot give a test
    /// world a store of its own (`config::key_store`).
    pub(crate) fn new(world: &World, mtm: MainThreadMarker) -> Result<Stores, WebError> {
        let mut registry = Registry::new();
        let world_store = registry.get_or_make(&StoreKey::World, || {
            config::key_store(world, &StoreKey::World, mtm)
        })?;
        Ok(Stores {
            world: world.clone(),
            mtm,
            registry,
            world_store,
        })
    }

    /// The store of `key`: the same object every time. `Err` when it cannot be had (a WebKit
    /// without `dataStoreForIdentifier:`); never the world's store in its place.
    pub(crate) fn get(&mut self, key: &StoreKey) -> Result<Retained<WKWebsiteDataStore>, WebError> {
        let (world, mtm) = (&self.world, self.mtm);
        self.registry
            .get_or_make(key, || config::key_store(world, key, mtm))
    }

    /// `StoreKey::World`'s store.
    pub(crate) fn world(&self) -> Retained<WKWebsiteDataStore> {
        self.world_store.clone()
    }

    /// Lets go of the store of `key` (an erase: the engine must not be what keeps it) and hands it
    /// back. `StoreKey::World` is never let go. The next `get` of the key asks WebKit again, which
    /// answers the same object while anything still holds it.
    pub(crate) fn release(&mut self, key: &StoreKey) -> Option<Retained<WKWebsiteDataStore>> {
        if matches!(key, StoreKey::World) {
            return None;
        }
        self.registry.remove(key)
    }

    /// The store of `key` if one was made, without making it.
    pub(crate) fn peek(&self, key: &StoreKey) -> Option<&Retained<WKWebsiteDataStore>> {
        self.registry.get(key)
    }

    /// How many stores exist (the world's included). For tests and diagnostics.
    pub(crate) fn len(&self) -> usize {
        self.registry.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::{ProfileId, SpaceId};
    use std::cell::Cell;
    use std::rc::Rc;

    fn profile(id: &str) -> StoreKey {
        StoreKey::Profile(ProfileId::parse(id).unwrap())
    }

    fn space(profile: &str, n: u64) -> StoreKey {
        StoreKey::Space(ProfileId::parse(profile).unwrap(), SpaceId::from_raw(n))
    }

    /// A value whose identity is the allocation, as a `Retained` store's is.
    fn object() -> Result<Rc<u8>, WebError> {
        Ok(Rc::new(0))
    }

    #[test]
    fn a_key_gets_the_same_object_every_time() {
        let mut stores = Registry::new();
        let made = Cell::new(0);
        let mut get = |key: &StoreKey| {
            stores
                .get_or_make(key, || {
                    made.set(made.get() + 1);
                    object()
                })
                .unwrap()
        };
        let a = get(&profile("p2"));
        let again = get(&profile("p2"));
        let other_key = get(&space("p2", 1));
        assert!(Rc::ptr_eq(&a, &again), "one object for one key");
        assert!(!Rc::ptr_eq(&a, &other_key), "another key, another object");
        assert_eq!(made.get(), 2, "made once per key");
        assert_eq!(stores.len(), 2);
    }

    #[test]
    fn equal_keys_built_apart_are_one_key() {
        let mut stores = Registry::new();
        let a = stores.get_or_make(&space("p2", 3), object).unwrap();
        let b = stores.get_or_make(&space("p2", 3), object).unwrap();
        let c = stores.get_or_make(&space("p2", 4), object).unwrap();
        let d = stores.get_or_make(&space("p3", 3), object).unwrap();
        assert!(Rc::ptr_eq(&a, &b));
        assert!(!Rc::ptr_eq(&a, &c) && !Rc::ptr_eq(&a, &d) && !Rc::ptr_eq(&c, &d));
        // A space's store is not its profile's.
        let profile_store = stores.get_or_make(&profile("p2"), object).unwrap();
        assert!(!Rc::ptr_eq(&a, &profile_store));
    }

    #[test]
    fn a_store_that_cannot_be_made_leaves_nothing_and_is_tried_again() {
        let mut stores: Registry<Rc<u8>> = Registry::new();
        let key = profile("p2");
        let refused = stores.get_or_make(&key, || Err(WebError::new("no store")));
        assert_eq!(refused.unwrap_err(), WebError::new("no store"));
        assert_eq!(stores.len(), 0);
        assert!(stores.get(&key).is_none());
        assert!(stores.get_or_make(&key, object).is_ok());
        assert_eq!(stores.len(), 1);
    }

    #[test]
    fn a_forgotten_store_is_made_again() {
        let mut stores = Registry::new();
        let key = space("personal", 2);
        let first = stores.get_or_make(&key, object).unwrap();
        let gone = stores.remove(&key).unwrap();
        assert!(Rc::ptr_eq(&first, &gone));
        assert!(stores.remove(&key).is_none());
        let second = stores.get_or_make(&key, object).unwrap();
        assert!(!Rc::ptr_eq(&first, &second));
    }
}
