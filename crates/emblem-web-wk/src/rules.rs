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
//!    `RemoveRules` came in the meantime (then it is dropped).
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
use objc2::rc::Retained;
use objc2_foundation::{NSError, NSString};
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
                Some(list) => with_rules(&weak, |r| r.arrived(&lookup_id, list)),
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
    let on_compiled = RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
        wk::guard(|| {
            // SAFETY: WebKit passes a valid list or nil, retained for the call.
            match unsafe { Retained::retain(list) } {
                Some(list) => with_rules(&done_weak, |r| r.arrived(&done_id, list)),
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

/// Runs `f` on the rules if the engine is still there and the state is not borrowed (it never
/// is when WebKit calls back from the run loop; if it were, the update is lost and said so).
fn with_rules(weak: &Weak<RefCell<Rules>>, f: impl FnOnce(&mut Rules)) {
    let Some(rules) = weak.upgrade() else { return };
    match rules.try_borrow_mut() {
        Ok(mut r) => f(&mut r),
        Err(_) => wk::report("a rule list callback found the rule state busy; update lost"),
    }
}
