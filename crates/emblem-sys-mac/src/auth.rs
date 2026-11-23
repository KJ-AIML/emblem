//! Touch ID, the watch or the Mac's password (P4 decision 4): `LAContext` with
//! `deviceOwnerAuthentication`, asked for every reveal and every copy, with no reuse window. A Mac
//! that cannot evaluate the policy is refused (`NotPossible`). The reply block goes through
//! `trampoline::guard` (R5), then hops to the main thread, where `done` runs.
//!
//! `LAContext` is looked up by name at run time (`AnyClass::get`), with `LocalAuthentication`
//! linked below, so no binding crate is needed.
//!
//! Never called by a test or a test world: those use `EMBLEM_TEST_AUTH` (default deny). Agents
//! never show the real sheet; it is an owner check.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{MainThreadMarker, msg_send};
use objc2_foundation::{NSError, NSString};

use crate::trampoline;

// SAFETY: an empty block that only links the system framework `LAContext` lives in; it declares
// no symbol, so nothing can be called through it with a wrong signature.
#[link(name = "LocalAuthentication", kind = "framework")]
unsafe extern "C" {}

/// `LAPolicyDeviceOwnerAuthentication`: biometrics, the watch, or the login password.
pub const DEVICE_OWNER_AUTHENTICATION: isize = 2;

/// What the person answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthResult {
    Allowed,
    Denied,
    /// The Mac cannot ask (no login password, no LocalAuthentication).
    NotPossible,
}

/// The answer for a Mac that could (`can_evaluate`) or could not ask, and what the person said.
pub fn result_of(can_evaluate: bool, success: bool) -> AuthResult {
    match (can_evaluate, success) {
        (false, _) => AuthResult::NotPossible,
        (true, true) => AuthResult::Allowed,
        (true, false) => AuthResult::Denied,
    }
}

/// A question out: the context (alive until the reply) and who waits for the answer.
struct Asking {
    _context: Retained<AnyObject>,
    done: Box<dyn FnOnce(AuthResult)>,
}

thread_local! {
    /// The questions out, by number: main thread only (`prove` and the reply's hop both run there).
    static ASKING: RefCell<BTreeMap<u64, Asking>> = const { RefCell::new(BTreeMap::new()) };
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// Asks the person to prove it is them, saying `reason`; `done` runs on the main thread with the
/// answer. Off the main thread, or on a Mac that cannot ask, `done` gets `NotPossible` at once.
pub fn prove(reason: &str, done: impl FnOnce(AuthResult) + 'static) {
    if MainThreadMarker::new().is_none() {
        done(AuthResult::NotPossible);
        return;
    }
    let Some(class) = AnyClass::get(c"LAContext") else {
        done(AuthResult::NotPossible);
        return;
    };
    // SAFETY: `LAContext` is an `NSObject` subclass; `new` returns a +1 instance or nil.
    let context: Option<Retained<AnyObject>> = unsafe { msg_send![class, new] };
    let Some(context) = context else {
        done(AuthResult::NotPossible);
        return;
    };
    let mut error: *mut NSError = std::ptr::null_mut();
    // SAFETY: `canEvaluatePolicy:error:` takes an `LAPolicy` (NSInteger) and an `NSError **`
    // out-parameter (autoreleased on return; never read here); `context` is a live LAContext.
    let can: Bool = unsafe {
        msg_send![&context, canEvaluatePolicy: DEVICE_OWNER_AUTHENTICATION, error: &mut error]
    };
    if result_of(can.as_bool(), false) == AuthResult::NotPossible {
        done(AuthResult::NotPossible);
        return;
    }
    let id = NEXT.with(|n| {
        let id = n.get();
        n.set(id.wrapping_add(1));
        id
    });
    let reply = RcBlock::new(move |success: Bool, _error: *mut NSError| {
        trampoline::guard(|| {
            let allowed = success.as_bool();
            // The reply comes on a queue of LocalAuthentication's: the answer goes to the main
            // thread, where the question waits.
            dispatch2::DispatchQueue::main().exec_async(move || {
                trampoline::guard(|| answer(id, result_of(true, allowed)));
            });
        });
    });
    let reason = NSString::from_str(reason);
    ASKING.with(|a| {
        a.borrow_mut().insert(
            id,
            Asking {
                _context: context.clone(),
                done: Box::new(done),
            },
        );
    });
    // SAFETY: `evaluatePolicy:localizedReason:reply:` takes an `LAPolicy`, an `NSString` and a
    // block `void (^)(BOOL, NSError *)`, which `reply` is (the framework copies it); `context` is
    // kept alive in `ASKING` until the answer.
    unsafe {
        let () = msg_send![
            &context,
            evaluatePolicy: DEVICE_OWNER_AUTHENTICATION,
            localizedReason: &*reason,
            reply: &*reply
        ];
    }
}

/// The answer to question `id`, on the main thread: its `done` runs once, and its context goes.
fn answer(id: u64, result: AuthResult) {
    let asking = ASKING.with(|a| a.borrow_mut().remove(&id));
    if let Some(asking) = asking {
        (asking.done)(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_policy_is_device_owner_authentication() {
        // LocalAuthentication's `LAPolicyDeviceOwnerAuthentication` (biometrics or the password);
        // 1 would be biometrics only, which a Mac without Touch ID cannot answer.
        assert_eq!(DEVICE_OWNER_AUTHENTICATION, 2);
    }

    #[test]
    fn a_mac_that_cannot_ask_is_refused_whatever_else() {
        assert_eq!(result_of(false, true), AuthResult::NotPossible);
        assert_eq!(result_of(false, false), AuthResult::NotPossible);
        assert_eq!(result_of(true, true), AuthResult::Allowed);
        assert_eq!(result_of(true, false), AuthResult::Denied);
    }

    #[test]
    fn an_answer_for_no_question_does_nothing() {
        answer(u64::MAX, AuthResult::Allowed);
        assert!(ASKING.with(|a| a.borrow().is_empty()));
    }
}
