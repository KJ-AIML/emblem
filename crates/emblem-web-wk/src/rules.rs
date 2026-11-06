//! Shield's content rule lists: `Effect::InstallRules` and `RemoveRules`.
//!
//! A list is named `shield::rule_list_id(hash)` (`emblem-shield-v1-<16 hex>`) in a
//! `WKContentRuleListStore` kept in the profile folder (`<profile>/WebKit/ContentRuleLists`), so
//! a test world never shares compiled lists with the real one, and a list is compiled once per
//! hash, ever:
//!
//! 1. `InstallRules` for the list that is already wanted (installing, or installed) does nothing;
//! 2. otherwise the list becomes the wanted one and the store is asked for it
//!    (`lookUpContentRuleListForIdentifier:`);
//! 3. only on a miss is the JSON compiled (`compileContentRuleListForIdentifier:…`);
//! 4. when the list arrives it replaces the installed one on every view's user content
//!    controller, and every view made later gets it too, unless another `InstallRules` or a
//!    `RemoveRules` came in the meantime (then it is dropped);
//! 5. once a list is installed, the store is pruned: every stored `emblem-shield-v1-*` list but
//!    the installed one and the wanted one is removed (`getAvailableContentRuleListIdentifiers:`,
//!    `removeContentRuleListForIdentifier:`), so the store holds one list, not one per hash ever
//!    seen. A list kept after `RemoveRules` stays until the next install, so turning Shield back
//!    on is a cache hit.
//!
//! Both store calls are asynchronous, so `apply` answers `Ok(None)` at once and the list is
//! installed when WebKit calls back. A list that does not compile is reported through
//! `last_error` (`WkEngine::rules_error`), not through `tracing` (this workspace has no logger
//! yet): the wanted list is cleared, so the same `InstallRules` may be tried again, and the list
//! that was installed before stays. Nothing panics. The JSON `[]` is never compiled (WebKit
//! refuses a list with no rules; the commands send `RemoveRules` for it).

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use emblem_domain::shield;
use emblem_engine::WebError;
use emblem_primitives::TabId;
use objc2::Message;
use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSError, NSString};
use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore, WKUserContentController};

use crate::wk;

/// The Shield state of the engine, shared with the store's completion handlers.
#[derive(Default)]
pub(crate) struct Rules {
    /// The identifier of the list the engine asked for last, from `InstallRules` until it is
    /// installed (or fails), removed or replaced.
    wanted: Option<String>,
    /// The list on every view now, with its identifier.
    installed: Option<(String, Retained<WKContentRuleList>)>,
    /// The user content controller of every live view.
    controllers: BTreeMap<TabId, Retained<WKUserContentController>>,
    /// How many lists were compiled (store misses) since the engine started.
    compiles: u64,
    /// Why the last list failed to compile or to install.
    last_error: Option<String>,
}

pub(crate) type SharedRules = Rc<RefCell<Rules>>;

/// The prefix of every Shield list identifier this crate stores (`shield::rule_list_id`); the
/// prune removes only these.
pub(crate) const LIST_PREFIX: &str = "emblem-shield-v1-";

impl Rules {
    pub(crate) fn installed_id(&self) -> Option<String> {
        self.installed.as_ref().map(|(id, _)| id.clone())
    }

    pub(crate) fn compiles(&self) -> u64 {
        self.compiles
    }

    pub(crate) fn last_error(&self) -> Option<String> {
        self.last_error.clone()
    }

    /// A new view: it gets the installed list, and the lists installed later.
    pub(crate) fn add_view(&mut self, tab: TabId, controller: Retained<WKUserContentController>) {
        if let Some((_, list)) = &self.installed {
            // SAFETY: both objects are live; called on the main thread (the engine's).
            unsafe { controller.addContentRuleList(list) };
        }
        self.controllers.insert(tab, controller);
    }

    /// A view that is gone.
    pub(crate) fn remove_view(&mut self, tab: TabId) {
        self.controllers.remove(&tab);
    }

    /// `RemoveRules`: nothing wanted, nothing installed.
    pub(crate) fn remove(&mut self) {
        self.wanted = None;
        if let Some((_, list)) = self.installed.take() {
            for controller in self.controllers.values() {
                // SAFETY: both objects are live; removing a list a controller does not hold is
                // a no-op.
                unsafe { controller.removeContentRuleList(&list) };
            }
        }
    }

    /// The list `id` arrived: install it if it is still the wanted one.
    fn arrived(&mut self, id: &str, list: Retained<WKContentRuleList>) {
        if self.wanted.as_deref() != Some(id) {
            return; // replaced or removed while WebKit worked
        }
        self.wanted = None;
        let old = self.installed.take();
        for controller in self.controllers.values() {
            if let Some((_, old)) = &old {
                // SAFETY: both objects are live.
                unsafe { controller.removeContentRuleList(old) };
            }
            // SAFETY: both objects are live.
            unsafe { controller.addContentRuleList(&list) };
        }
        self.installed = Some((id.to_owned(), list));
        self.last_error = None;
    }

    /// The list `id` could not be had.
    fn failed(&mut self, id: &str, why: String) {
        if self.wanted.as_deref() == Some(id) {
            self.wanted = None;
        }
        self.last_error = Some(format!("{id}: {why}"));
    }
}

/// `InstallRules {json, hash}` (see the module docs).
pub(crate) fn install(
    rules: &SharedRules,
    store: &Retained<WKContentRuleListStore>,
    json: &str,
    hash: &[u8; 32],
) -> Result<(), WebError> {
    let id = shield::rule_list_id(hash);
    if json.trim() == "[]" {
        return Err(WebError::new(
            "a rule list with no rules is never compiled (send RemoveRules)",
        ));
    }
    {
        let mut r = rules
            .try_borrow_mut()
            .map_err(|_| WebError::new("the rule state is busy"))?;
        let installed_now = r.installed.as_ref().is_some_and(|(have, _)| *have == id);
        if r.wanted.as_deref() == Some(id.as_str()) || (r.wanted.is_none() && installed_now) {
            return Ok(());
        }
        r.wanted = Some(id.clone());
    }
    let weak = Rc::downgrade(rules);
    let json = json.to_owned();
    let compile_store = store.clone();
    let lookup_id = id.clone();
    let on_lookup = RcBlock::new(move |list: *mut WKContentRuleList, _error: *mut NSError| {
        wk::guard(|| {
            // SAFETY: WebKit passes a valid list or nil, retained for the call; retaining it
            // keeps it alive after.
            match unsafe { Retained::retain(list) } {
                Some(list) => arrived(&weak, &compile_store, &lookup_id, list),
                // A miss (the store's error says "not found"): compile it.
                None => compile(&weak, &compile_store, &lookup_id, &json),
            }
        })
    });
    let ns_id = NSString::from_str(&id);
    // SAFETY: the store, the identifier and the handler are live; WebKit copies the handler and
    // calls it once, on the main thread.
    unsafe {
        store.lookUpContentRuleListForIdentifier_completionHandler(Some(&ns_id), Some(&on_lookup))
    };
    Ok(())
}

/// Compiles `json` as the list `id`, unless it is no longer wanted.
fn compile(weak: &Weak<RefCell<Rules>>, store: &WKContentRuleListStore, id: &str, json: &str) {
    let mut still_wanted = false;
    with_rules(weak, |r| {
        still_wanted = r.wanted.as_deref() == Some(id);
        if still_wanted {
            r.compiles += 1;
        }
    });
    if !still_wanted {
        return;
    }
    let done_weak = weak.clone();
    let done_id = id.to_owned();
    let done_store = store.retain();
    let on_compiled = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
        wk::guard(|| {
            // SAFETY: WebKit passes a valid list or nil, retained for the call.
            match unsafe { Retained::retain(list) } {
                Some(list) => arrived(&done_weak, &done_store, &done_id, list),
                None => {
                    let why = NonNull::new(error).map_or_else(
                        || "WebKit returned neither a list nor an error".to_owned(),
                        // SAFETY: a non-null NSError that WebKit keeps alive for the call.
                        |e| unsafe { e.as_ref() }.localizedDescription().to_string(),
                    );
                    with_rules(&done_weak, |r| r.failed(&done_id, why));
                }
            }
        })
    });
    let ns_id = NSString::from_str(id);
    let ns_json = NSString::from_str(json);
    // SAFETY: the store, both strings and the handler are live; WebKit copies the handler and
    // calls it once, on the main thread.
    unsafe {
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(&ns_id),
            Some(&ns_json),
            Some(&on_compiled),
        );
    }
}

/// The list `id` arrived: install it (`Rules::arrived`), and if it is now the installed one,
/// prune the store.
fn arrived(
    weak: &Weak<RefCell<Rules>>,
    store: &WKContentRuleListStore,
    id: &str,
    list: Retained<WKContentRuleList>,
) {
    let mut installed = false;
    with_rules(weak, |r| {
        r.arrived(id, list);
        installed = r.installed.as_ref().is_some_and(|(have, _)| have == id);
    });
    if installed {
        prune(weak, store);
    }
}

/// Removes every stored Shield list but the installed and the wanted one (read when the store
/// answers, so a list asked for in the meantime is kept). Nothing is removed once the engine is
/// gone.
fn prune(weak: &Weak<RefCell<Rules>>, store: &WKContentRuleListStore) {
    let weak = weak.clone();
    let remove_store = store.retain();
    let on_ids = RcBlock::new(move |ids: *mut NSArray<NSString>| {
        wk::guard(|| {
            // SAFETY: WebKit passes a valid array or nil, alive for the call.
            let Some(ids) = (unsafe { ids.as_ref() }) else {
                return;
            };
            let mut keep: Option<Vec<String>> = None;
            with_rules(&weak, |r| {
                keep = Some(
                    r.installed_id()
                        .into_iter()
                        .chain(r.wanted.clone())
                        .collect(),
                );
            });
            let Some(keep) = keep else { return };
            for id in ids.iter() {
                let text = id.to_string();
                if text.starts_with(LIST_PREFIX) && !keep.contains(&text) {
                    let done = RcBlock::new(|_error: *mut NSError| wk::guard(|| ()));
                    // SAFETY: the store, the identifier and the handler are live; WebKit copies
                    // the handler. A list a view still holds stays valid (it is mapped).
                    unsafe {
                        remove_store.removeContentRuleListForIdentifier_completionHandler(
                            Some(&id),
                            Some(&done),
                        );
                    }
                }
            }
        })
    });
    // SAFETY: the store and the handler are live; WebKit copies the handler and calls it once,
    // on the main thread.
    unsafe { store.getAvailableContentRuleListIdentifiers(Some(&on_ids)) };
}

/// Runs `f` on the rules if the engine is still there and the state is not borrowed (it never
/// is when WebKit calls back from the run loop; if it were, the update is lost and said so).
fn with_rules(weak: &Weak<RefCell<Rules>>, f: impl FnOnce(&mut Rules)) {
    let Some(rules) = weak.upgrade() else { return };
    match rules.try_borrow_mut() {
        Ok(mut r) => f(&mut r),
        Err(_) => wk::report("a rule list callback found the rule state busy; update lost"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prune_prefix_is_the_identifier_prefix() {
        let id = shield::rule_list_id(&[0xab; 32]);
        assert!(id.starts_with(LIST_PREFIX), "{id}");
        assert_eq!(id.len(), LIST_PREFIX.len() + 16);
    }
}
