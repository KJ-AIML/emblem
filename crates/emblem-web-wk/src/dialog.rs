//! Page dialogs, sign-ins and certificate questions, held (`emblem_domain::dialogs`).
//!
//! WebKit hands the UI delegate a completion handler for `alert`, `confirm` and `prompt`, and
//! the navigation delegate one for an authentication challenge. None of them is shown here, and
//! none blocks: the delegate copies the handler into a `Once`, keeps it in the `Desk` under a new
//! `DialogId`, sends `WebEvent::Dialog`, and returns. The engine queues the dialog on its tab,
//! and the window shows it when that tab is selected; the answer comes back as
//! `Effect::AnswerDialog` (`Desk::answer`).
//!
//! **Exactly once.** A handler that is released without being called is a WebKit assertion, and
//! a page whose handler is never called waits for ever. So every `Once` is answered:
//! - by `Desk::answer` (the person's answer);
//! - with a cancel by `Desk::answer_all_of`, when the engine starts a load in its view
//!   (`Navigate`, `Reload`, `Back`, `Forward`: a page held by an `alert` could not leave it), its
//!   page commits a new page by itself, its content process dies, or the view goes
//!   (`Delegate::detach`, from the view's drop);
//! - with a cancel by its own drop, whatever else happened (a panic, a lost reply, the engine's
//!   own end): `Once::drop` runs inside `wk::guard`.
//!
//! The cancel of each kind: `alert` OK, `confirm` false, `prompt` nil, a sign-in "no credential"
//! (`UseCredential` with nil: the page then shows what the server sends to someone who did not
//! sign in), a certificate rejected (`CancelAuthenticationChallenge`: nothing is loaded from it).
//!
//! **Bounded.** At most `MAX_PER_VIEW` dialogs wait per view (the engine keeps at most
//! `dialogs::DIALOG_CAP` per tab and cancels the rest; this is the backstop). Certificate
//! questions about one server of one view share a dialog: each connection WebKit opens to it
//! asks, and one answer settles them all.
//!
//! **Certificates (inv §5).** A server-trust challenge (`Delegate::challenge`) is let through at
//! once (`useCredential` with the server's trust) for `localhost`, `127.0.0.0/8` and `::1`
//! (`dialogs::cert_excused`) and for a site the person let through this run in a view of the same
//! privacy (`Desk::bypass`, keyed by private-or-not and site: a private tab's choice never excuses
//! a normal tab, nor the reverse). Any other is evaluated by the system, asynchronously
//! (`evaluate_trust`, never blocking the main thread). A trusted one gets WebKit's default
//! handling. An untrusted one asks (`CertError`) only when its server is the one of the view's
//! main-frame navigation in flight (`Loads::asks_about`); any other (a subresource, a frame, a
//! fetch, anything after the page committed) is refused without a word, as Safari and Chrome do,
//! so a page cannot raise "Visit anyway" for some other domain. **Visit anyway** (`Accept`) lets
//! the site's registrable domain through for the rest of the run, in memory only. **Go back**
//! (`Cancel`) refuses the server: the main-frame load fails before it commits, so the tab stays
//! on the page it was on (a new tab stays blank). That is "back" as the person sees it;
//! `goBack` would go one page further. `[decided-by-agent]`
//!
//! **Origins.** A dialog names the frame that asks (`Delegate::ask`'s `origin`). A sub-frame with
//! an opaque origin (a sandboxed or `srcdoc` frame) has no site to name, so its dialog is answered
//! with a cancel and never shown: it must not borrow the page's name.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::ptr::NonNull;

use block2::RcBlock;
use emblem_domain::{DialogAnswer, popups};
use emblem_primitives::{DialogId, SiteUrl, SurfaceId};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{ClassType, Message, msg_send, sel};
use objc2_foundation::{
    NSError, NSString, NSURLAuthenticationChallenge, NSURLAuthenticationMethodServerTrust,
    NSURLCredential, NSURLCredentialPersistence, NSURLProtectionSpace,
    NSURLSessionAuthChallengeDisposition,
};
use objc2_security::SecTrust;

use crate::wk;

/// At most this many dialogs wait per view; past it a new one is answered with a cancel at once.
pub const MAX_PER_VIEW: usize = 16;

/// WebKit's completion handler for one auth challenge.
pub(crate) type AuthDone =
    RcBlock<dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential)>;

/// WebKit's completion handler for one dialog, until it is answered.
pub(crate) enum Handler {
    Alert(RcBlock<dyn Fn()>),
    Confirm(RcBlock<dyn Fn(Bool)>),
    /// `default` is what OK without a typed answer gives (`DialogAnswer::Accept`).
    Prompt {
        done: RcBlock<dyn Fn(*mut NSString)>,
        default: String,
    },
    /// A sign-in or a server-trust challenge (`challenge` says which; `None` until it is read,
    /// and then the answer is WebKit's default handling).
    Auth {
        done: AuthDone,
        challenge: Option<Retained<NSURLAuthenticationChallenge>>,
    },
    /// A download's destination (`download`): **Download** (`Accept`) places the file
    /// (`place`) and answers its URL; anything else, or a drop, answers nil (WebKit cancels it).
    Download {
        done: RcBlock<dyn Fn(*mut objc2_foundation::NSURL)>,
        place: Option<Place>,
    },
    /// A page's camera and/or microphone request (#80): **Allow** (`Accept`) grants it; anything
    /// else, or a drop, denies it.
    Permission(RcBlock<dyn Fn(objc2_web_kit::WKPermissionDecision)>),
}

/// What picks a download's file when it may go ahead.
pub(crate) type Place = Box<dyn FnOnce() -> Option<Retained<objc2_foundation::NSURL>>>;

/// A handler that is answered exactly once: by `answer`, or with a cancel by its drop.
pub(crate) struct Once(Option<Handler>);

impl Once {
    pub(crate) fn new(handler: Handler) -> Once {
        Once(Some(handler))
    }

    /// Calls the handler with `answer` (see the module docs for what each kind makes of each
    /// answer). Answers whether it was still there to call.
    pub(crate) fn answer(&mut self, answer: &DialogAnswer) -> bool {
        let Some(handler) = self.0.take() else {
            return false;
        };
        match handler {
            Handler::Alert(done) => done.call(()),
            Handler::Confirm(done) => {
                let ok = matches!(answer, DialogAnswer::Accept | DialogAnswer::Text(_));
                done.call((Bool::new(ok),));
            }
            Handler::Prompt { done, default } => {
                let text = match answer {
                    DialogAnswer::Accept => Some(NSString::from_str(&default)),
                    DialogAnswer::Text(text) => Some(NSString::from_str(text)),
                    DialogAnswer::Cancel | DialogAnswer::Credentials { .. } => None,
                };
                let ptr = text
                    .as_ref()
                    .map_or(std::ptr::null_mut(), |t| Retained::as_ptr(t).cast_mut());
                done.call((ptr,));
            }
            Handler::Auth { done, challenge } => {
                // Whatever goes wrong working out the answer, the handler is still called: with
                // WebKit's default handling.
                let worked = challenge.as_ref().and_then(|c| {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        auth_answer(c, answer)
                    }))
                    .ok()
                });
                let (disposition, credential) = worked.unwrap_or((
                    NSURLSessionAuthChallengeDisposition::PerformDefaultHandling,
                    None,
                ));
                let ptr = credential
                    .as_ref()
                    .map_or(std::ptr::null_mut(), |c| Retained::as_ptr(c).cast_mut());
                done.call((disposition, ptr));
            }
            Handler::Download { done, place } => {
                let url = match answer {
                    DialogAnswer::Accept => place.and_then(|place| {
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(place))
                            .ok()
                            .flatten()
                    }),
                    _ => None,
                };
                let ptr = url
                    .as_ref()
                    .map_or(std::ptr::null_mut(), |u| Retained::as_ptr(u).cast_mut());
                done.call((ptr,));
            }
            Handler::Permission(decide) => {
                let decision = match answer {
                    DialogAnswer::Accept => objc2_web_kit::WKPermissionDecision::Grant,
                    _ => objc2_web_kit::WKPermissionDecision::Deny,
                };
                decide.call((decision,));
            }
        }
        true
    }

    /// What a download's destination handler places when it is accepted.
    pub(crate) fn set_place(&mut self, then: Place) {
        if let Some(Handler::Download { place, .. }) = &mut self.0 {
            *place = Some(then);
        }
    }

    /// A prompt's default text (what OK without a typed answer gives).
    pub(crate) fn set_default(&mut self, text: String) {
        if let Some(Handler::Prompt { default, .. }) = &mut self.0 {
            *default = text;
        }
    }

    /// The challenge an auth handler answers (`unwrap_challenge`'s).
    pub(crate) fn set_challenge(&mut self, real: Retained<NSURLAuthenticationChallenge>) {
        if let Some(Handler::Auth { challenge, .. }) = &mut self.0 {
            *challenge = Some(real);
        }
    }

    /// Answers an auth challenge with `disposition` and no credential (WebKit's default handling,
    /// a refusal). Any other handler is answered with a cancel.
    pub(crate) fn finish(&mut self, disposition: NSURLSessionAuthChallengeDisposition) {
        match self.0.take() {
            Some(Handler::Auth { done, .. }) => done.call((disposition, std::ptr::null_mut())),
            Some(other) => {
                self.0 = Some(other);
                self.answer(&DialogAnswer::Cancel);
            }
            None => {}
        }
    }

    /// Lets a server-trust challenge through: `useCredential` with the server's own trust.
    pub(crate) fn trust_server(&mut self) {
        self.answer(&DialogAnswer::Accept);
    }
}

impl Drop for Once {
    fn drop(&mut self) {
        // A drop can run from WebKit's side (a block released), so it is guarded too.
        wk::guard(|| {
            self.answer(&DialogAnswer::Cancel);
        });
    }
}

/// The challenge behind the one WebKit hands the delegate. WebKit passes a
/// `WKNSURLAuthenticationChallenge`, a `WKObject` (an `NSProxy`) that forwards every message to
/// a real `NSURLAuthenticationChallenge` and has no methods of its own, so a checked message send
/// (objc2's, in a debug build) to it fails. The real one is its forwarding target. A challenge
/// that is a real one already is answered as it is. `None` when neither is at hand.
pub(crate) fn unwrap_challenge(
    challenge: &NSURLAuthenticationChallenge,
) -> Option<Retained<NSURLAuthenticationChallenge>> {
    let object: &AnyObject = challenge.as_ref();
    let class = object.class();
    if class.instance_method(sel!(protectionSpace)).is_some() {
        return Some(challenge.retain());
    }
    class.instance_method(sel!(forwardingTargetForSelector:))?;
    // SAFETY: `forwardingTargetForSelector:` (checked above to be a method of the object's class)
    // takes a selector and returns an object or nil, autoreleased; we are on the main thread.
    let target: Option<Retained<AnyObject>> =
        unsafe { msg_send![object, forwardingTargetForSelector: sel!(protectionSpace)] };
    target?.downcast::<NSURLAuthenticationChallenge>().ok()
}

/// Is `challenge` a server-trust one (a certificate), rather than a sign-in?
pub(crate) fn is_server_trust(challenge: &NSURLAuthenticationChallenge) -> bool {
    // SAFETY: reading an immutable framework constant.
    let trust = unsafe { NSURLAuthenticationMethodServerTrust };
    *challenge.protectionSpace().authenticationMethod() == *trust
}

/// The server's trust of a server-trust challenge (`NSURLProtectionSpace.serverTrust`), if any.
pub(crate) fn server_trust(challenge: &NSURLAuthenticationChallenge) -> Option<NonNull<SecTrust>> {
    trust_of(&challenge.protectionSpace())
}

/// `space.serverTrust`, if it has one.
fn trust_of(space: &NSURLProtectionSpace) -> Option<NonNull<SecTrust>> {
    // SAFETY: `serverTrust` is a property of NSURLProtectionSpace (Security category) returning a
    // `SecTrustRef` (encoded `^{__SecTrust=}`), owned by the space, which `challenge` keeps.
    let trust: *mut SecTrust = unsafe { msg_send![space, serverTrust] };
    NonNull::new(trust)
}

/// What a sign-in or certificate challenge gets for `answer` (see the module docs).
fn auth_answer(
    challenge: &NSURLAuthenticationChallenge,
    answer: &DialogAnswer,
) -> (
    NSURLSessionAuthChallengeDisposition,
    Option<Retained<NSURLCredential>>,
) {
    if is_server_trust(challenge) {
        let credential = match (answer, server_trust(challenge)) {
            (DialogAnswer::Accept, Some(trust)) => {
                // SAFETY: `credentialForTrust:` is a class method of NSURLCredential taking a live
                // `SecTrustRef` (the challenge keeps it) and returning an autoreleased credential.
                let c: Option<Retained<NSURLCredential>> = unsafe {
                    msg_send![NSURLCredential::class(), credentialForTrust: trust.as_ptr()]
                };
                c
            }
            _ => None,
        };
        return match credential {
            Some(c) => (NSURLSessionAuthChallengeDisposition::UseCredential, Some(c)),
            None => (
                NSURLSessionAuthChallengeDisposition::CancelAuthenticationChallenge,
                None,
            ),
        };
    }
    let credential = match answer {
        DialogAnswer::Credentials { user, password } => {
            Some(NSURLCredential::credentialWithUser_password_persistence(
                &NSString::from_str(user),
                &NSString::from_str(password.expose()),
                NSURLCredentialPersistence::ForSession,
            ))
        }
        _ => None,
    };
    // With no credential: go on without one (the server's own page for that).
    (
        NSURLSessionAuthChallengeDisposition::UseCredential,
        credential,
    )
}

/// One dialog the desk holds.
struct Entry {
    surface: SurfaceId,
    /// Usually one; several for one server's certificate (each connection asks).
    handlers: Vec<Once>,
    /// For a certificate question: `host:port` (others about it join this one) and the site
    /// **Visit anyway** lets through, with whether the view is private (a private tab's bypass is
    /// its own, and a normal tab's never applies to a private one).
    cert: Option<(String, Option<(bool, String)>)>,
    /// For a download question: the site **Download** lets download without asking, with
    /// whether the view is private.
    download: Option<(bool, String)>,
}

/// The handlers of every view of one engine, by `DialogId` (see the module docs). Shared with
/// every view's delegate, weakly, so the engine owns it; when it goes, what it still holds is
/// answered with a cancel.
#[derive(Default)]
pub(crate) struct Desk {
    last_id: Cell<u64>,
    held: RefCell<BTreeMap<DialogId, Entry>>,
    /// The sites (registrable domains) whose certificate errors are let through this run, each
    /// for private views or for the others (`true` is private).
    bypass: RefCell<BTreeSet<(bool, String)>>,
    /// The sites that may download without a gesture this run (**Download**), per privacy.
    download_allow: RefCell<BTreeSet<(bool, String)>>,
    /// How many handlers were called, for tests and diagnostics.
    answered: Cell<u64>,
}

impl Desk {
    /// Keeps `once` for a dialog of the view `surface`; answers its new id, which the caller
    /// sends in `WebEvent::Dialog`. `None` when nothing is to be sent: past `MAX_PER_VIEW` (it is
    /// answered with a cancel now), or a certificate question about a server (`cert_key`) the
    /// view already asks about (it joins that one).
    pub(crate) fn hold(
        &self,
        surface: SurfaceId,
        once: Once,
        cert: Option<(String, Option<(bool, String)>)>,
    ) -> Option<DialogId> {
        let Ok(mut held) = self.held.try_borrow_mut() else {
            self.cancel(once);
            return None;
        };
        if let Some((key, _)) = &cert
            && let Some(entry) = held
                .values_mut()
                .find(|e| e.surface == surface && e.cert.as_ref().is_some_and(|(k, _)| k == key))
        {
            entry.handlers.push(once);
            return None;
        }
        if held.values().filter(|e| e.surface == surface).count() >= MAX_PER_VIEW {
            drop(held);
            self.cancel(once);
            return None;
        }
        let next = self.last_id.get().saturating_add(1);
        self.last_id.set(next);
        let id = DialogId(next);
        held.insert(
            id,
            Entry {
                surface,
                handlers: vec![once],
                cert,
                download: None,
            },
        );
        Some(id)
    }

    /// Keeps a download's destination handler `once` behind a question of the view `surface`
    /// (`site`: what **Download** lets through). As `hold`.
    pub(crate) fn hold_download(
        &self,
        surface: SurfaceId,
        once: Once,
        site: (bool, String),
    ) -> Option<DialogId> {
        let id = self.hold(surface, once, None)?;
        if let Ok(mut held) = self.held.try_borrow_mut()
            && let Some(entry) = held.get_mut(&id)
        {
            entry.download = Some(site);
        }
        Some(id)
    }

    /// May `site` download without a question (**Download** this run) in a view that is
    /// `private` (or not)?
    pub(crate) fn download_allowed(&self, private: bool, site: &str) -> bool {
        self.download_allow
            .try_borrow()
            .is_ok_and(|a| a.contains(&(private, site.to_owned())))
    }

    /// Answers `once` with a cancel now (it is never shown).
    pub(crate) fn cancel(&self, once: Once) {
        self.settle(vec![once], &DialogAnswer::Cancel);
    }

    /// Answers the dialog `id` (`Effect::AnswerDialog`). An id it does not hold is fine: it was
    /// answered already. **Visit anyway** on a certificate question lets its site through.
    pub(crate) fn answer(&self, id: DialogId, answer: &DialogAnswer) {
        let entry = self
            .held
            .try_borrow_mut()
            .ok()
            .and_then(|mut h| h.remove(&id));
        let Some(entry) = entry else {
            return;
        };
        if let (Some((_, Some(site))), DialogAnswer::Accept) = (&entry.cert, answer)
            && let Ok(mut bypass) = self.bypass.try_borrow_mut()
        {
            bypass.insert(site.clone());
        }
        if let (Some(site), DialogAnswer::Accept) = (&entry.download, answer)
            && let Ok(mut allow) = self.download_allow.try_borrow_mut()
        {
            allow.insert(site.clone());
        }
        self.settle(entry.handlers, answer);
    }

    /// Answers every dialog of the view `surface` with a cancel (its page committed a new page,
    /// crashed, or the view went).
    pub(crate) fn answer_all_of(&self, surface: SurfaceId) {
        let gone: Vec<Entry> = match self.held.try_borrow_mut() {
            Ok(mut held) => {
                let ids: Vec<DialogId> = held
                    .iter()
                    .filter(|(_, e)| e.surface == surface)
                    .map(|(id, _)| *id)
                    .collect();
                ids.iter().filter_map(|id| held.remove(id)).collect()
            }
            Err(_) => Vec::new(),
        };
        for entry in gone {
            self.settle(entry.handlers, &DialogAnswer::Cancel);
        }
    }

    /// Calls each handler (outside any borrow: a handler may call back into WebKit).
    fn settle(&self, handlers: Vec<Once>, answer: &DialogAnswer) {
        for mut once in handlers {
            if once.answer(answer) {
                self.answered.set(self.answered.get().saturating_add(1));
            }
        }
    }

    /// Is `site` let through this run (**Visit anyway**) for a view that is `private` (or not)?
    pub(crate) fn bypassed(&self, private: bool, site: &str) -> bool {
        self.bypass
            .try_borrow()
            .is_ok_and(|b| b.contains(&(private, site.to_owned())))
    }

    /// The dialogs held now, in order.
    pub(crate) fn ids(&self) -> Vec<DialogId> {
        self.held
            .try_borrow()
            .map(|h| h.keys().copied().collect())
            .unwrap_or_default()
    }

    /// How many handlers were called so far.
    pub(crate) fn answered(&self) -> u64 {
        self.answered.get()
    }
}

/// The registrable domain **Visit anyway** lets through for a certificate of `host`.
pub(crate) fn site_of_host(host: &str) -> Option<String> {
    let url = SiteUrl::parse(&format!("https://{host}/")).ok()?;
    popups::site_of(&url)
}

/// The words of a certificate error the system gave as `error` (a `CFErrorRef`, toll-free bridged
/// to `NSError`), for the warning. Never the certificate's own text.
pub(crate) fn cert_summary(error: Option<&NSError>) -> String {
    // Security.framework's codes (SecBase.h).
    const EXPIRED: isize = -67818;
    const NOT_YET_VALID: isize = -67819;
    const HOST_MISMATCH: isize = -67602;
    const NOT_TRUSTED: isize = -67843;
    let text = match error.map(NSError::code) {
        Some(EXPIRED | NOT_YET_VALID) => "Its certificate has expired or is not valid yet.",
        Some(HOST_MISMATCH) => "Its certificate is for a different site.",
        Some(NOT_TRUSTED) => "Its certificate is not signed by an authority this Mac trusts.",
        _ => "Its certificate is not valid.",
    };
    format!("This connection is not private. {text}")
}

// Security.framework's asynchronous trust evaluation, which objc2-security does not bind (it
// takes a dispatch queue). The result block runs on `queue`.
// SAFETY: the declaration matches `SecTrust.h`: `OSStatus SecTrustEvaluateAsyncWithError(
// SecTrustRef trust, dispatch_queue_t queue, SecTrustWithErrorCallback result)`, where the
// callback is `void (^)(SecTrustRef, bool, CFErrorRef)` (`Bool`: one byte, 0 or 1, like C's
// `bool` on Apple's platforms).
#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecTrustEvaluateAsyncWithError(
        trust: NonNull<SecTrust>,
        queue: *mut c_void,
        result: &block2::DynBlock<dyn Fn(*mut c_void, Bool, *mut NSError)>,
    ) -> i32;
}

/// Evaluates `trust` with the system's policy without blocking: `done(true, _)` when it is
/// trusted, `done(false, error)` when not, on the main queue, once. `false` when the evaluation
/// could not start (then `done` is never called, and dropping what it holds answers it).
pub(crate) fn evaluate_trust(
    trust: NonNull<SecTrust>,
    done: impl FnOnce(bool, Option<&NSError>) + 'static,
) -> bool {
    let done = RefCell::new(Some(done));
    // The C `bool` of the callback is one byte, as `Bool` (`BOOL`) is on Apple's platforms.
    let block = RcBlock::new(move |_trust: *mut c_void, ok: Bool, error: *mut NSError| {
        wk::guard(|| {
            // SAFETY: Security passes a valid CFErrorRef (an NSError) or NULL, alive for the call.
            let error = unsafe { error.as_ref() };
            if let Some(done) = done.try_borrow_mut().ok().and_then(|mut d| d.take()) {
                done(ok.as_bool(), error);
            }
        })
    });
    let queue = std::ptr::from_ref(dispatch2::DispatchQueue::main())
        .cast_mut()
        .cast::<c_void>();
    // SAFETY: `trust` is a live SecTrustRef (the caller's challenge keeps it), the main queue is
    // a valid queue that lives for ever, and Security copies the block; we are on the main
    // queue, as the function requires of its caller.
    let status = unsafe { SecTrustEvaluateAsyncWithError(trust, queue, &block) };
    status == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::AnyThread;
    use std::rc::Rc;

    /// A handler that counts its calls.
    fn counting_alert() -> (Once, Rc<Cell<u32>>) {
        let calls = Rc::new(Cell::new(0));
        let seen = Rc::clone(&calls);
        let block = RcBlock::new(move || wk::guard(|| seen.set(seen.get() + 1)));
        let erased: RcBlock<dyn Fn()> = block;
        (Once::new(Handler::Alert(erased)), calls)
    }

    #[test]
    fn a_handler_is_called_once_by_answer_or_by_drop() {
        let (mut once, calls) = counting_alert();
        assert!(once.answer(&DialogAnswer::Accept));
        assert!(!once.answer(&DialogAnswer::Accept));
        drop(once);
        assert_eq!(calls.get(), 1);
        let (once, calls) = counting_alert();
        drop(once);
        assert_eq!(calls.get(), 1, "the drop answers");
    }

    /// The crash this guards against: WebKit throws when an auth completion handler is released
    /// uncalled. One whose challenge could not be read is still called, with default handling.
    #[test]
    fn an_auth_handler_without_its_challenge_still_answers() {
        let seen = Rc::new(Cell::new(Vec::new()));
        let log = Rc::clone(&seen);
        let block = RcBlock::new(
            move |d: NSURLSessionAuthChallengeDisposition, c: *mut NSURLCredential| {
                wk::guard(|| {
                    let mut v = log.take();
                    v.push((d.0, c.is_null()));
                    log.set(v);
                })
            },
        );
        let done: AuthDone = block;
        drop(Once::new(Handler::Auth {
            done,
            challenge: None,
        }));
        let default = NSURLSessionAuthChallengeDisposition::PerformDefaultHandling.0;
        assert_eq!(seen.take(), [(default, true)]);
    }

    /// #80: a camera or microphone request is granted only by **Allow**; any other answer, and a
    /// drop (the tab closed, the view went), deny it; either way exactly once.
    #[test]
    fn a_capture_request_is_granted_only_by_allow() {
        use objc2_web_kit::WKPermissionDecision;
        let decided = |answer: Option<DialogAnswer>| {
            let seen = Rc::new(Cell::new(Vec::new()));
            let log = Rc::clone(&seen);
            let block = RcBlock::new(move |d: WKPermissionDecision| {
                wk::guard(|| {
                    let mut v = log.take();
                    v.push(d.0);
                    log.set(v);
                })
            });
            let decide: RcBlock<dyn Fn(WKPermissionDecision)> = block;
            let mut once = Once::new(Handler::Permission(decide));
            if let Some(answer) = answer {
                once.answer(&answer);
            }
            drop(once);
            seen.take()
        };
        let (grant, deny) = (WKPermissionDecision::Grant.0, WKPermissionDecision::Deny.0);
        assert_eq!(decided(Some(DialogAnswer::Accept)), [grant]);
        assert_eq!(decided(Some(DialogAnswer::Cancel)), [deny]);
        assert_eq!(decided(None), [deny], "the drop denies");
    }

    #[test]
    fn the_desk_answers_once_and_cancels_a_views_dialogs() {
        let desk = Desk::default();
        let (a, a_calls) = counting_alert();
        let (b, b_calls) = counting_alert();
        let id_a = desk.hold(SurfaceId(1), a, None).unwrap();
        let id_b = desk.hold(SurfaceId(2), b, None).unwrap();
        assert_ne!(id_a, id_b);
        desk.answer(id_a, &DialogAnswer::Accept);
        desk.answer(id_a, &DialogAnswer::Accept);
        assert_eq!(a_calls.get(), 1);
        desk.answer_all_of(SurfaceId(2));
        assert_eq!(b_calls.get(), 1);
        assert!(desk.ids().is_empty());
        assert_eq!(desk.answered(), 2);
    }

    #[test]
    fn a_view_holds_at_most_max_per_view() {
        let desk = Desk::default();
        let mut calls = Vec::new();
        for _ in 0..MAX_PER_VIEW + 3 {
            let (once, c) = counting_alert();
            calls.push(c);
            desk.hold(SurfaceId(1), once, None);
        }
        assert_eq!(desk.ids().len(), MAX_PER_VIEW);
        let cancelled = calls.iter().filter(|c| c.get() == 1).count();
        assert_eq!(cancelled, 3, "the extras are answered at once");
        drop(desk);
        assert!(
            calls.iter().all(|c| c.get() == 1),
            "the desk's end answers the rest"
        );
    }

    #[test]
    fn certificate_questions_about_one_server_share_a_dialog() {
        let desk = Desk::default();
        let key = || {
            Some((
                "bad.example:443".to_owned(),
                Some((false, "bad.example".to_owned())),
            ))
        };
        let (a, a_calls) = counting_alert();
        let (b, b_calls) = counting_alert();
        let id = desk.hold(SurfaceId(1), a, key());
        assert!(id.is_some());
        assert_eq!(desk.hold(SurfaceId(1), b, key()), None, "joins the first");
        assert!(!desk.bypassed(false, "bad.example"));
        desk.answer(id.unwrap(), &DialogAnswer::Accept);
        assert_eq!((a_calls.get(), b_calls.get()), (1, 1));
        assert!(
            desk.bypassed(false, "bad.example"),
            "Visit anyway lets the site through"
        );
        assert!(
            !desk.bypassed(true, "bad.example"),
            "a normal tab's bypass is never a private tab's"
        );
    }

    /// objc2 checks every message send in a debug build: `serverTrust` (a Security category
    /// method) must pass, or every https page of a debug build would fall back to default
    /// handling.
    #[test]
    fn a_protection_space_answers_server_trust() {
        // SAFETY: NSURLProtectionSpace's initializer with live strings; the constant is
        // immutable.
        let space = unsafe {
            NSURLProtectionSpace::initWithHost_port_protocol_realm_authenticationMethod(
                NSURLProtectionSpace::alloc(),
                &NSString::from_str("bad.example"),
                443,
                Some(&NSString::from_str("https")),
                None,
                Some(NSURLAuthenticationMethodServerTrust),
            )
        };
        assert!(trust_of(&space).is_none(), "made by hand: no trust");
    }

    #[test]
    fn a_site_is_the_registrable_domain_of_the_host() {
        assert_eq!(
            site_of_host("www.bad.example"),
            Some("bad.example".to_owned())
        );
        assert_eq!(
            cert_summary(None),
            "This connection is not private. Its certificate is not valid."
        );
    }
}
