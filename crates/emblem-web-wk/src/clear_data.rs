//! `Effect::ClearData` (#8): what sites keep in the stores of a profile goes, the stores stay.
//!
//! - **The cache** is WebKit's disk cache, memory cache and the old application cache. **Cookies and
//!   site data** is every other kind WebKit names (`allWebsiteDataTypes`), so a kind that a newer
//!   macOS adds is cleared with them. A service worker's own caches (`FetchCache`) are site data: the
//!   site wrote them, and it breaks without them.
//! - **Passwords typed in a server's own sign-in** (Basic Auth) are kept by WebKit for the session and
//!   are in none of the public kinds, so the site would stay signed in: `config::CREDENTIALS` is asked for
//!   too. A WebKit that does not know the name skips it.
//! - **A store with no view** is opened for the clear and let go after it; one the engine holds is
//!   that object (`stores`).
//! - **The cache is cleared twice,** the second time 2 seconds later (`erase::EMPTY_AGAIN`): WebKit
//!   writes a file to its disk cache about a second after it came, and a clear just before leaves
//!   it there (measured in the live suite: from 0.75 to 0.9 s the page got its old copy back).
//! - WebKit answers once per store; `WebEvent::DataCleared` goes out after the last answer.

use std::cell::Cell;
use std::rc::Rc;

use emblem_engine::WebEvent;
use emblem_primitives::{Millis, ReplyId, StoreKey};
use objc2::rc::Retained;
use objc2_foundation::{NSDate, NSSet, NSString};
use objc2_web_kit::WKWebsiteDataStore;

use crate::{WkEngine, config, erase};

#[derive(Debug, Clone, Copy)]
pub(crate) struct What {
    pub(crate) cookies: bool,
    pub(crate) cache: bool,
}

/// `since` as WebKit takes it: 0 is ever.
fn date(since: Millis) -> Retained<NSDate> {
    if since.0 == 0 {
        NSDate::distantPast()
    } else {
        let secs = std::time::Duration::from_millis(since.0).as_secs_f64();
        NSDate::dateWithTimeIntervalSince1970(secs)
    }
}

/// What runs when a pass over the stores is done.
type Then = Rc<dyn Fn()>;

/// Removes `kinds` from every one of `stores`, then runs `then`, once.
fn remove(
    stores: &Rc<Vec<Retained<WKWebsiteDataStore>>>,
    kinds: &NSSet<NSString>,
    since: &NSDate,
    then: Then,
) {
    let left = Rc::new(Cell::new(stores.len()));
    for store in stores.iter() {
        // The block keeps the stores until WebKit is done with them.
        let (left, held, then) = (left.clone(), stores.clone(), then.clone());
        config::remove_data(store, kinds, since, move || {
            let _held = &held;
            left.set(left.get().saturating_sub(1));
            if left.get() == 0 {
                then();
            }
        });
    }
}

impl WkEngine {
    /// `Effect::ClearData`. A store that cannot be had fails the answer, and the others are cleared.
    pub(crate) fn clear_data(&self, keys: &[StoreKey], what: What, since: Millis, reply: ReplyId) {
        let (mut stores, mut refused) = (Vec::new(), None);
        for key in keys {
            let held = self.stores.peek(key).cloned();
            match held.map_or_else(|| config::key_store(&self.world, key, self.mtm), Ok) {
                Ok(store) => stores.push(store),
                Err(why) => refused = Some(why.message),
            }
        }
        let events = self.events.clone();
        let answer = WebEvent::DataCleared {
            reply,
            value: refused.map_or(Ok(()), Err),
        };
        let done: Then = Rc::new(move || events(answer.clone()));
        if stores.is_empty() {
            done();
            return;
        }
        let (stores, since) = (Rc::new(stores), date(since));
        let kinds = config::data_types(what.cookies, what.cache, self.mtm);
        if !what.cache {
            remove(&stores, &kinds, &since, done);
            return;
        }
        let cache = config::data_types(false, true, self.mtm);
        let (mtm, held, from) = (self.mtm, stores.clone(), since.clone());
        let again: Then = Rc::new(move || {
            let (stores, cache, since, done) =
                (held.clone(), cache.clone(), from.clone(), done.clone());
            erase::after(mtm, erase::EMPTY_AGAIN, move || {
                remove(&stores, &cache, &since, done.clone());
            });
        });
        remove(&stores, &kinds, &since, again);
    }
}
