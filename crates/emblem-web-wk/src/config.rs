//! How a page view is configured: the user agent, the preferences, and which website data store
//! (cookies, storage, caches) it uses.
//!
//! - The user agent ends in `user_agent::application_name` (`Version/<Safari> Safari/605.1.15`),
//!   so sites serve what they serve Safari.
//! - `elementFullscreenEnabled` (the Fullscreen API: videos) and
//!   `javaScriptCanOpenWindowsAutomatically` are on.
//! - Data stores, by world:
//!   - the real world uses `WKWebsiteDataStore.defaultDataStore`;
//!   - a test world uses `dataStoreForIdentifier:` with a name-based UUID (v5) of the world's
//!     name in [`WORLD_STORE_NAMESPACE`]: the same world always finds its own store again, and
//!     no test world ever touches the real one (R9);
//!   - a private tab gets a `nonPersistentDataStore` of its own, so two private tabs share
//!     nothing with each other or with the world;
//!   - the other keys (`StoreKey::Profile`, `StoreKey::Space`, P5) use `dataStoreForIdentifier:`
//!     with `uuid_v5(namespace = the world's own UUID, name = key.text())` ([`key_store_id`]):
//!     inside one world the same key always finds the same store, two keys never share one, and
//!     two worlds never share one (R9). They are refused on a WebKit without that call (macOS 13
//!     and before): sharing the world's store would leak one profile's sign-ins into another.

#![allow(unsafe_code)]

use emblem_domain::user_agent;
use emblem_engine::WebError;
use emblem_primitives::{StoreKey, World};
use objc2::rc::Retained;
use objc2::{ClassType, MainThreadMarker, sel};
use objc2_foundation::{NSDate, NSSet, NSString, NSUUID};
use objc2_web_kit::{
    WKWebViewConfiguration, WKWebsiteDataStore, WKWebsiteDataTypeDiskCache,
    WKWebsiteDataTypeMemoryCache, WKWebsiteDataTypeOfflineWebApplicationCache,
};

use crate::wk;

/// The namespace of the test-world store UUIDs (RFC 9562 §5.5). Fixed for ever: changing it
/// gives every test world a new, empty store.
pub const WORLD_STORE_NAMESPACE: [u8; 16] = [
    0xa2, 0x2f, 0xfa, 0x72, 0x3c, 0xb6, 0x4a, 0xfa, 0x8c, 0xa9, 0x2d, 0xfc, 0x6f, 0xfa, 0x66, 0x25,
];

/// A name-based UUID, version 5 (SHA-1), of `name` in `namespace` (RFC 9562 §5.5): the first 16
/// bytes of `SHA-1(namespace ‖ name)`, with the version (5) and the variant (`10`) bits set.
pub fn uuid_v5(namespace: &[u8; 16], name: &str) -> [u8; 16] {
    let mut hasher = sha1_smol::Sha1::new();
    hasher.update(namespace);
    hasher.update(name.as_bytes());
    let digest = hasher.digest().bytes();
    let mut out = [0_u8; 16];
    for (slot, byte) in out.iter_mut().zip(digest.iter()) {
        *slot = *byte;
    }
    out[6] = (out[6] & 0x0f) | 0x50;
    out[8] = (out[8] & 0x3f) | 0x80;
    out
}

/// `bytes` in the canonical text form (`8-4-4-4-12` lower-case hex digits).
pub fn uuid_text(bytes: &[u8; 16]) -> String {
    let h: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// The identifier of a world's WebKit data store: `None` for the real world (it uses the default
/// store), the UUIDv5 of the name for a test world.
pub fn world_store_id(world: &World) -> Option<[u8; 16]> {
    match world {
        World::Real => None,
        World::Named(name) => Some(uuid_v5(&WORLD_STORE_NAMESPACE, name.as_str())),
    }
}

/// The name `World::Real`'s identifier namespace is made from. A test world's name is a-z, 0-9
/// and `-` only, so the real world's namespace can never be a test world's.
const REAL_WORLD_NAMESPACE_NAME: &str = "@real";

/// The namespace the identifiers of `world`'s other stores are made in: a test world's own UUID
/// (`world_store_id`), and for the real world (which has no identifier, it uses the default
/// store) the UUID of a name no test world can have.
pub fn world_namespace(world: &World) -> [u8; 16] {
    match world {
        World::Real => uuid_v5(&WORLD_STORE_NAMESPACE, REAL_WORLD_NAMESPACE_NAME),
        World::Named(name) => uuid_v5(&WORLD_STORE_NAMESPACE, name.as_str()),
    }
}

/// The identifier of the WebKit data store of `key` in `world`: `None` for `StoreKey::World` in
/// the real world (the default store), the world's own UUID for `StoreKey::World` in a test
/// world, and for every other key `uuid_v5(world_namespace(world), key.text())`. Pure: the same
/// world and key always give the same identifier, and a different key or world a different one.
pub fn key_store_id(world: &World, key: &StoreKey) -> Option<[u8; 16]> {
    match key {
        StoreKey::World => world_store_id(world),
        other => Some(uuid_v5(&world_namespace(world), &other.text())),
    }
}

/// An `NSUUID` of `bytes`, from the text form: objc2-foundation 0.3.2's `NSUUID::from_bytes`
/// fails its own debug encoding check (`[16C]` for `*`).
fn ns_uuid(bytes: &[u8; 16]) -> Result<Retained<NSUUID>, WebError> {
    NSUUID::from_string(&NSString::from_str(&uuid_text(bytes)))
        .ok_or_else(|| WebError::new("NSUUID refused a data store id"))
}

/// Does this WebKit have the class method `selector` on `WKWebsiteDataStore`?
fn store_class_responds(selector: objc2::runtime::Sel) -> bool {
    WKWebsiteDataStore::class()
        .metaclass()
        .responds_to(selector)
}

/// The persistent data store of `key` in `world`. `StoreKey::World` in the real world is the
/// default store. Every other store is made by identifier, which a WebKit without
/// `dataStoreForIdentifier:` (before macOS 14) cannot do: that is refused (a test world would
/// have to share the real store, another profile's space the world's).
pub(crate) fn key_store(
    world: &World,
    key: &StoreKey,
    mtm: MainThreadMarker,
) -> Result<Retained<WKWebsiteDataStore>, WebError> {
    match key_store_id(world, key) {
        None => {
            // SAFETY: a class property read on the main thread (`mtm`).
            Ok(unsafe { WKWebsiteDataStore::defaultDataStore(mtm) })
        }
        Some(bytes) => {
            if !store_class_responds(sel!(dataStoreForIdentifier:)) {
                return Err(WebError::new(format!(
                    "this WebKit has no dataStoreForIdentifier: (macOS 14+), so the store {:?} \
                     cannot be had without sharing another one",
                    key.text()
                )));
            }
            let id = ns_uuid(&bytes)?;
            // SAFETY: the selector exists (checked above); `id` is a live NSUUID that is not the
            // all-zero UUID (its version bits are 5), which is the one value WebKit refuses.
            Ok(unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&id, mtm) })
        }
    }
}

/// Asks WebKit to remove the data of the identified store `bytes` (cookies, sign-ins, site data),
/// and calls `done` with `None` once it has, or with WebKit's reason when it refused (it does while
/// a web view still uses the store). `Err` when this WebKit cannot (before macOS 14), and `done` is
/// not called then.
///
/// `anchor` is a data store object that exists (the engine's own, the world's). WebKit crashes
/// when a store removal (or `fetchAllDataStoreIdentifiers`) is the FIRST WebKit call of a process:
/// the reply is posted to WebKit's main run loop, which does not exist until some WebKit object
/// has been made (`SIGSEGV`, `os_unfair_lock_lock` from `RunLoop::dispatch` on
/// `com.apple.WebKit.WebsiteDataStoreIO`, address `0x48`). Found in the live suite, and measured
/// with a bare process: with no WebKit object made both calls crash; after any one (the default
/// store, a store by identifier, a non-persistent store, even a bare `WKWebViewConfiguration`) both
/// work. Taking the anchor as an argument keeps a call from being added without one: the engine
/// makes its world store before its launch retry.
pub(crate) fn remove_store(
    _anchor: &WKWebsiteDataStore,
    bytes: &[u8; 16],
    done: impl Fn(Option<String>) + 'static,
    mtm: MainThreadMarker,
) -> Result<(), WebError> {
    if !store_class_responds(sel!(removeDataStoreForIdentifier:completionHandler:)) {
        return Err(WebError::new(
            "this WebKit cannot remove a data store (macOS 14+)",
        ));
    }
    let id = ns_uuid(bytes)?;
    let handler = block2::RcBlock::new(move |error: *mut objc2_foundation::NSError| {
        wk::guard(|| {
            // SAFETY: WebKit passes a valid NSError or nil, alive for the call.
            let reason = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
            done(reason);
        })
    });
    // SAFETY: the selector exists (checked above); `id` is a live NSUUID and the handler a live
    // block (WebKit copies it and calls it once), on the main thread (`mtm`).
    unsafe {
        WKWebsiteDataStore::removeDataStoreForIdentifier_completionHandler(&id, &handler, mtm)
    };
    Ok(())
}

/// Empties `store` now: every kind of website data (cookies, sign-ins, local storage, caches, ...)
/// of every age. `done` is called once WebKit has. This works while the store is in use, which is
/// what `remove_store` cannot do.
pub(crate) fn empty_store(
    store: &WKWebsiteDataStore,
    done: impl Fn() + 'static,
    mtm: MainThreadMarker,
) {
    // SAFETY: a class method that makes a set, on the main thread (`mtm`).
    let types = unsafe { WKWebsiteDataStore::allWebsiteDataTypes(mtm) };
    remove_data(store, &types, &NSDate::distantPast(), done);
}

/// WebKit's name (`WKWebsiteDataRecordPrivate.h`) for the passwords of Basic Auth it keeps for the
/// session.
const CREDENTIALS: &str = "_WKWebsiteDataTypeCredentials";

/// WebKit's names for the cache, for everything else a site keeps (`cookies`), or for both
/// (`clear_data`).
pub(crate) fn data_types(
    cookies: bool,
    cache: bool,
    mtm: MainThreadMarker,
) -> Retained<NSSet<NSString>> {
    // SAFETY: immutable framework constants.
    let caches = unsafe {
        [
            WKWebsiteDataTypeDiskCache,
            WKWebsiteDataTypeMemoryCache,
            WKWebsiteDataTypeOfflineWebApplicationCache,
        ]
    };
    // SAFETY: a class method that makes a set, on the main thread (`mtm`).
    let all = unsafe { WKWebsiteDataStore::allWebsiteDataTypes(mtm) };
    let mut chosen: Vec<Retained<NSString>> = all
        .iter()
        .filter(|kind| {
            if caches.iter().any(|c| **c == **kind) {
                cache
            } else {
                cookies
            }
        })
        .collect();
    if cookies {
        chosen.push(NSString::from_str(CREDENTIALS));
    }
    NSSet::from_retained_slice(&chosen)
}

/// Removes the data of `types` that `store` got since `since`. `done` is called once WebKit has; a
/// view may be using the store.
pub(crate) fn remove_data(
    store: &WKWebsiteDataStore,
    types: &NSSet<NSString>,
    since: &NSDate,
    done: impl Fn() + 'static,
) {
    let handler = block2::RcBlock::new(move || {
        wk::guard(&done);
    });
    // SAFETY: `store` (a main-thread object), the set, the date and the handler are live; WebKit
    // copies the handler and calls it once, on the main thread.
    unsafe { store.removeDataOfTypes_modifiedSince_completionHandler(types, since, &handler) };
}

/// A fresh, empty, in-memory data store for one private tab.
pub(crate) fn private_store(mtm: MainThreadMarker) -> Retained<WKWebsiteDataStore> {
    // SAFETY: a class method that makes a new object, on the main thread.
    unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) }
}

/// The text WebKit adds to the user agent, for the installed Safari's version.
pub(crate) fn application_name(safari_version: Option<&str>) -> Retained<NSString> {
    NSString::from_str(&user_agent::application_name(safari_version))
}

/// A new configuration for one page view: its own user content controller (rule lists are added
/// per view), `store` for its data.
pub(crate) fn configuration(
    mtm: MainThreadMarker,
    application_name: &NSString,
    store: &WKWebsiteDataStore,
) -> Retained<WKWebViewConfiguration> {
    // SAFETY: plain WebKit object construction and setters on the main thread; every argument is
    // a live object.
    unsafe {
        let config = WKWebViewConfiguration::new(mtm);
        config.setApplicationNameForUserAgent(Some(application_name));
        config.setWebsiteDataStore(store);
        let prefs = config.preferences();
        prefs.setElementFullscreenEnabled(true);
        prefs.setJavaScriptCanOpenWindowsAutomatically(true);
        config
    }
}

/// A new configuration for a reading view (`reader_view`): `configuration`, then locked down.
/// JavaScript is off for the page (`WKWebpagePreferences.allowsContentJavaScript = false` in the
/// configuration's default preferences, which every navigation of the view uses: its page's own
/// scripts do not run, and nor do the handlers of an inline `onclick`), and nothing opens a window
/// by itself or goes full screen. (The app's own scripts in the isolated world, `eval`, still
/// run: that is how find reads the page.) `store` is the view's own non-persistent store.
pub(crate) fn reader_configuration(
    mtm: MainThreadMarker,
    application_name: &NSString,
    store: &WKWebsiteDataStore,
) -> Retained<WKWebViewConfiguration> {
    let config = configuration(mtm, application_name, store);
    // SAFETY: plain WebKit property setters on live objects, on the main thread.
    unsafe {
        let prefs = config.preferences();
        prefs.setElementFullscreenEnabled(false);
        prefs.setJavaScriptCanOpenWindowsAutomatically(false);
        config
            .defaultWebpagePreferences()
            .setAllowsContentJavaScript(false);
    }
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(u: [u8; 16]) -> String {
        uuid_text(&u)
    }

    /// RFC 9562's DNS namespace and the vector every UUID library agrees on.
    #[test]
    fn uuid_v5_matches_the_known_vector() {
        let dns = [
            0x6b, 0xa7, 0xb8, 0x10, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4,
            0x30, 0xc8,
        ];
        assert_eq!(
            hex(uuid_v5(&dns, "python.org")),
            "886313e1-3b8a-5372-9b90-0c9aee199e5d"
        );
    }

    #[test]
    fn test_worlds_get_a_stable_store_and_the_real_world_none() {
        assert_eq!(world_store_id(&World::Real), None);
        let t1 = World::parse("t1").unwrap();
        // Computed independently: Python's uuid.uuid5(UUID('a22ffa72-…-2dfc6ffa6625'), 't1').
        assert_eq!(
            hex(world_store_id(&t1).unwrap()),
            "fc9c7fff-1c92-5b02-85db-e14456338cc9"
        );
        assert_eq!(world_store_id(&t1), world_store_id(&t1));
        let t2 = World::parse("t2").unwrap();
        assert_ne!(world_store_id(&t1), world_store_id(&t2));
    }

    fn keys() -> Vec<StoreKey> {
        let p = |s| emblem_primitives::ProfileId::parse(s).unwrap();
        let sp = emblem_primitives::SpaceId::from_raw;
        vec![
            StoreKey::World,
            StoreKey::Profile(p("personal")),
            StoreKey::Profile(p("p2")),
            StoreKey::Profile(p("p3")),
            StoreKey::Space(p("personal"), sp(1)),
            StoreKey::Space(p("personal"), sp(2)),
            StoreKey::Space(p("p2"), sp(1)),
            StoreKey::Space(p("p2"), sp(2)),
            StoreKey::Space(p("p22"), sp(1)),
            StoreKey::Space(p("p2"), sp(21)),
        ]
    }

    #[test]
    fn a_key_has_the_same_identifier_every_time_in_a_world() {
        let t1 = World::parse("t1").unwrap();
        for key in keys() {
            assert_eq!(key_store_id(&t1, &key), key_store_id(&t1, &key), "{key:?}");
        }
        // Pinned, so a change of the derivation (which would orphan every profile's cookies) is
        // loud. Computed independently: Python's `uuid.uuid5(ns, "profile:p2")`, `ns` being
        // `uuid5(WORLD_STORE_NAMESPACE, "t1")`.
        assert_eq!(
            hex(key_store_id(
                &t1,
                &StoreKey::Profile(emblem_primitives::ProfileId::parse("p2").unwrap())
            )
            .unwrap()),
            "3bf164b1-e1b7-56ee-bfc2-d6514fbf1b42"
        );
    }

    #[test]
    fn identifiers_are_valid_version_5_uuids() {
        for world in [World::Real, World::parse("t1").unwrap()] {
            for key in keys().iter().skip(1) {
                let id = key_store_id(&world, key).unwrap();
                assert_eq!(id[6] >> 4, 5, "version 5: {key:?}");
                assert_eq!(id[8] >> 6, 0b10, "RFC variant: {key:?}");
                assert_ne!(id, [0; 16], "WebKit refuses the all-zero UUID");
                let text = uuid_text(&id);
                assert_eq!(text.len(), 36);
                assert_eq!(text.matches('-').count(), 4);
                assert!(
                    text.bytes()
                        .all(|b| b == b'-' || b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                );
            }
        }
    }

    #[test]
    fn no_two_keys_or_worlds_share_an_identifier() {
        let worlds = [
            World::Real,
            World::parse("t1").unwrap(),
            World::parse("t2").unwrap(),
            World::parse("real").unwrap(),
            World::parse("t5s2-1").unwrap(),
        ];
        let mut seen = std::collections::BTreeSet::new();
        let mut count = 0;
        for world in &worlds {
            for key in keys() {
                // The real world's `World` store is the default one: no identifier to compare.
                if let Some(id) = key_store_id(world, &key) {
                    count += 1;
                    assert!(seen.insert(id), "{world:?} {key:?} repeats an identifier");
                }
            }
            // A world's namespace is no store of its own, except through `StoreKey::World` in a
            // test world (where it is the world's own identifier, counted above).
            assert_eq!(
                world_namespace(world) == world_store_id(world).unwrap_or([0; 16]),
                world.is_test()
            );
        }
        assert_eq!(count, worlds.len() * 9 + (worlds.len() - 1));
        // The real world's namespace is not any test world's.
        for world in &worlds[1..] {
            assert_ne!(world_namespace(&World::Real), world_namespace(world));
        }
    }

    #[test]
    fn the_world_key_is_todays_choice() {
        assert_eq!(key_store_id(&World::Real, &StoreKey::World), None);
        let t1 = World::parse("t1").unwrap();
        assert_eq!(
            key_store_id(&t1, &StoreKey::World),
            world_store_id(&t1),
            "a test world's World store is its own identifier store"
        );
    }
}
