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
//!     nothing with each other or with the world.

#![allow(unsafe_code)]

use emblem_domain::user_agent;
use emblem_engine::WebError;
use emblem_primitives::World;
use objc2::rc::Retained;
use objc2::{ClassType, MainThreadMarker, sel};
use objc2_foundation::{NSString, NSUUID};
use objc2_web_kit::{WKWebViewConfiguration, WKWebsiteDataStore};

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

/// The persistent data store of `world`. A test world on a WebKit without
/// `dataStoreForIdentifier:` (before macOS 14) is refused: it would have to share the real one.
pub(crate) fn world_store(
    world: &World,
    mtm: MainThreadMarker,
) -> Result<Retained<WKWebsiteDataStore>, WebError> {
    match world_store_id(world) {
        None => {
            // SAFETY: a class property read on the main thread (`mtm`).
            Ok(unsafe { WKWebsiteDataStore::defaultDataStore(mtm) })
        }
        Some(bytes) => {
            if !WKWebsiteDataStore::class()
                .metaclass()
                .responds_to(sel!(dataStoreForIdentifier:))
            {
                return Err(WebError::new(
                    "this WebKit has no dataStoreForIdentifier: (macOS 14+), so a test world \
                     cannot have a data store of its own",
                ));
            }
            // From the text form: objc2-foundation 0.3.2's `NSUUID::from_bytes` fails its own
            // debug encoding check (`[16C]` for `*`).
            let id = NSUUID::from_string(&NSString::from_str(&uuid_text(&bytes)))
                .ok_or_else(|| WebError::new("NSUUID refused the world's store id"))?;
            // SAFETY: the selector exists (checked above); `id` is a live NSUUID that is not the
            // all-zero UUID (its version bits are 5), which is the one value WebKit refuses.
            Ok(unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&id, mtm) })
        }
    }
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
}
