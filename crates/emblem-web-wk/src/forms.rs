//! The forms script of the vault (P4, decisions 5, 6, 8, 11, 12, 21 and 22): which content world it
//! runs in, its message handler, what that handler lets through, the passwords pages send (the
//! holds), filling, and the check after a sign-in.
//!
//! **Where it runs (decision 11).** `SCRIPT` (`forms.js`) is a `WKUserScript` at document end, main
//! frame only, in the content world `WORLD` (`EmblemVault`), which is neither the page's world nor
//! the `Emblem` world that `page.text`, find and eval use: no page and no script-socket command can
//! reach it. Its handler `HANDLER` (`emblemVault`) is added in that world only
//! (`addScriptMessageHandler:contentWorld:name:`), so the page's `window.webkit.messageHandlers` has
//! no such name and a post from the page throws (WindowServer test
//! `forms_handler_is_not_in_the_page_world`). `PASSKEYS_OFF` (`passkeys_off.js`, decision 21) is the
//! one page-world script, at document start, main frame only; it holds no secret and sends nothing.
//!
//! **Which views (decision 12, R4, R6).** `scripts_for(private, flag_on)`: never a private view,
//! never while the `passwords` flag is off, never a reading view (it is made elsewhere). The flag
//! going off (`set_forms_enabled(false)`) takes the handler and both scripts off every live view's
//! controller and drops every hold; going on puts them on every live view that is not private, the
//! scripts applying from its next document. A window a page opens shares its opener's controller.
//!
//! **What a message must be (decision 11).** Before anything is read of it (`admits`, then the
//! token bucket, then `read_message`): the posting frame is the main frame; the view is a tab's (not
//! a pending window's), not private, not a reading view; the flag is on; the page the view
//! committed (the delegate's, never `WKWebView.URL`, which during a provisional load is the
//! address it is going to) is http or https, and the posting document's origin
//! (`frameInfo.securityOrigin`) is that page's (review H1: a page that is leaving is never
//! named by the site it goes to); at most `RATE_PER_S` messages a second per view (`Bucket`, monotonic clock). The body is a
//! dictionary whose keys are exactly the kind's, `kind` one of `focus`, `left`, `sent`, `name`,
//! `gone`, `refused`, every value of its exact type (a boolean is not a number), a user name at most
//! `MAX_USER_CHARS` characters, a password 1 to `MAX_PASSWORD_BYTES` bytes, neither with a control
//! character (nor half a surrogate pair), a rectangle's four numbers finite and in
//! `0..=MAX_RECT`. Anything else is dropped, and nothing of its content is logged.
//!
//! **Holds (decision 5).** A `sent` password becomes a `Secret` in the hold table (`Holds`:
//! `HoldId -> (TabId, Site at send time, Secret, Instant)`), at most `HOLDS_PER_TAB` per tab (the
//! oldest goes), never older than `HOLD_MAX`: each hold has its own one-shot timer that drops it
//! then, and every touch of the table and every effect the engine applies expire the old ones too
//! (review L3); dropped when its tab's view goes (`DestroyView`), on `vault_drop_hold`, and when the flag goes
//! off. Only `WebEvent::SignInSent {hold}` leaves web-wk; the app reads the password with
//! `vault_with_hold`, inside a closure. The JavaScript string is copied out once (its UTF-16 units,
//! zeroed after decoding) and the `Secret` zeroes its bytes on drop, as a best effort.
//!
//! **Filling (decision 6).** `vault_fill` checks the tab is still on the site, then runs a fixed
//! function body (`FILL_SCRIPT`, `NAME_SCRIPT`) with `callAsyncJavaScript` in `WORLD` with `user`,
//! `password` and `expected` (the page's `scheme://host[:port]` now) as ARGUMENTS, never as text in
//! the script. The script writes only when `location.protocol + "//" + location.host` still equals
//! `expected`, never into a `new-password` box, the name only into an empty box, through this
//! world's native `value` setter, then `input` and `change`.
//!
//! **The check (decision 9).** `VaultCheckSignIn` asks `hasPassword()` in `WORLD`; the answer is
//! `WebEvent::SignInChecked`, and anything but a plain `false` (an error, no script) counts as a
//! password box still there: nothing is saved on doubt.
//!
//! Every handler and completion callback runs inside `wk::guard` (R5).

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::NonNull;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use block2::RcBlock;
use emblem_domain::vault::{FieldKind, HOLD_MAX_MS, PageRect, Site};
use emblem_engine::{WebError, WebEvent};
use emblem_primitives::{HoldId, Secret, SiteUrl, TabId, Username};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_foundation::{
    NSDictionary, NSError, NSNumber, NSRange, NSRunLoop, NSRunLoopCommonModes, NSString, NSTimer,
};
use objc2_web_kit::{
    WKContentWorld, WKFrameInfo, WKScriptMessage, WKScriptMessageHandler, WKUserContentController,
    WKUserScript, WKUserScriptInjectionTime, WKWebView,
};

use crate::delegates::Delegate;
use crate::{WkEngine, wk};

/// The content world of the forms script and its handler.
pub const WORLD: &str = "EmblemVault";

/// The name of the message handler, in `WORLD` only.
pub const HANDLER: &str = "emblemVault";

/// The forms script's source (at most 16 KB, decision 22).
pub const SCRIPT: &str = include_str!("forms.js");

/// The page-world passkey shim (decision 21): the only page-world script; no secret in it.
pub const PASSKEYS_OFF: &str = include_str!("passkeys_off.js");

/// The longest user name a page may send, in characters.
pub const MAX_USER_CHARS: usize = 256;

/// The longest password a page may send, in UTF-8 bytes.
pub const MAX_PASSWORD_BYTES: usize = 4096;

/// The largest coordinate or size of a field's rectangle, in CSS pixels.
pub const MAX_RECT: f32 = 100_000.0;

/// At most this many messages a second per view.
pub const RATE_PER_S: u64 = 20;

/// At most this many passwords held per tab (the oldest goes).
pub const HOLDS_PER_TAB: usize = 8;

/// A held password lives at most this long.
pub const HOLD_MAX: Duration = Duration::from_millis(HOLD_MAX_MS);

/// The fill: a fixed function body, its values in the call's arguments.
pub(crate) const FILL_SCRIPT: &str =
    "return window.__emblemVault ? window.__emblemVault.fill(user, password, expected) : false";

/// The first step's fill: the name alone.
pub(crate) const NAME_SCRIPT: &str =
    "return window.__emblemVault ? window.__emblemVault.name(user, expected) : false";

/// The check after a sign-in: is a password box still on the page? No script there is "yes".
pub(crate) const CHECK_SCRIPT: &str =
    "return window.__emblemVault ? window.__emblemVault.hasPassword() : true";

/// Does a view get the forms script and its handler? Never a private one, never with the flag off.
pub fn scripts_for(private: bool, flag_on: bool) -> bool {
    !private && flag_on
}

/// `scheme://host[:port]` of `url`, as the page's `location.protocol + "//" + location.host` says
/// it (the port only when it is not the scheme's own); `None` for anything but http and https.
pub(crate) fn origin_text(url: &SiteUrl) -> Option<String> {
    let scheme = url.scheme();
    let default = match scheme {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let host = url.host_str()?;
    Some(match url.port_or_known_default() {
        Some(port) if port != default => format!("{scheme}://{host}:{port}"),
        _ => format!("{scheme}://{host}"),
    })
}

// ---- what a message must be (pure) -------------------------------------------------------------

/// What a message tells, once checked. Its `Debug` shows no user name or password (`Username` and
/// `Secret` redact theirs).
#[derive(Debug)]
pub(crate) enum Msg {
    Focus {
        field: FieldKind,
        wide: bool,
        rect: PageRect,
    },
    Left,
    Sent {
        user: Username,
        password: Secret,
    },
    Name {
        user: Username,
    },
    Gone,
    Refused,
}

/// The type of a value in a message's body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Missing,
    Text,
    Bool,
    Number,
    Dict,
    Other,
}

/// UTF-16 units copied out of a string, zeroed when dropped (a password passes through here).
pub(crate) struct Units(pub(crate) Vec<u16>);

impl Drop for Units {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&self.0);
    }
}

/// A message's body as the validator reads it: a dictionary (WebKit's `NSDictionary`, or a fake in
/// the tests). Every reader answers `None` for a value of another type.
pub(crate) trait Dict: Sized {
    fn len(&self) -> usize;
    fn kind(&self, key: &str) -> Kind;
    /// The UTF-16 units of the string at `key`, if it is at most `max_units` long (nothing is
    /// copied of a longer one).
    fn units(&self, key: &str, max_units: usize) -> Option<Units>;
    fn boolean(&self, key: &str) -> Option<bool>;
    fn number(&self, key: &str) -> Option<f32>;
    fn dict(&self, key: &str) -> Option<Self>;
}

/// Are the body's keys exactly `keys`?
fn exactly<D: Dict>(body: &D, keys: &[&str]) -> bool {
    body.len() == keys.len() && keys.iter().all(|k| body.kind(k) != Kind::Missing)
}

/// A short word (a kind, a field) at `key`.
fn word<D: Dict>(body: &D, key: &str) -> Option<String> {
    let units = body.units(key, 16)?;
    String::from_utf16(&units.0).ok()
}

/// The user name at `key`: at most `MAX_USER_CHARS` characters, no control character, no half of a
/// surrogate pair; `nonempty` refuses one that is only spaces.
fn user_at<D: Dict>(body: &D, key: &str, nonempty: bool) -> Option<Username> {
    let units = body.units(key, MAX_USER_CHARS.saturating_mul(2))?;
    let text = String::from_utf16(&units.0).ok()?;
    if text.chars().count() > MAX_USER_CHARS || text.chars().any(char::is_control) {
        return None;
    }
    let user = Username::new(&text)?;
    (!nonempty || !user.is_empty()).then_some(user)
}

/// The password at `key`: 1 to `MAX_PASSWORD_BYTES` bytes of text with no control character and no
/// half of a surrogate pair. It is a `Secret` from the moment it is a `String`.
fn password_at<D: Dict>(body: &D, key: &str) -> Option<Secret> {
    let units = body.units(key, MAX_PASSWORD_BYTES)?;
    let secret = Secret::new(String::from_utf16(&units.0).ok()?);
    drop(units);
    let fits = (1..=MAX_PASSWORD_BYTES).contains(&secret.len())
        && !secret.expose().chars().any(char::is_control);
    fits.then_some(secret)
}

/// A field's rectangle: exactly `x`, `y`, `w`, `h`, each a finite number in `0..=MAX_RECT`.
fn rect_of<D: Dict>(rect: &D) -> Option<PageRect> {
    if !exactly(rect, &["x", "y", "w", "h"]) {
        return None;
    }
    let n = |key: &str| {
        rect.number(key)
            .filter(|v| v.is_finite() && (0.0..=MAX_RECT).contains(v))
    };
    Some(PageRect {
        x: n("x")?,
        y: n("y")?,
        w: n("w")?,
        h: n("h")?,
    })
}

/// The message `body` holds, or `None` when it is not exactly one of the six.
pub(crate) fn read_message<D: Dict>(body: &D) -> Option<Msg> {
    match word(body, "kind")?.as_str() {
        "focus" => {
            if !exactly(body, &["kind", "field", "wide", "rect"]) {
                return None;
            }
            let field = match word(body, "field")?.as_str() {
                "password" => FieldKind::Password,
                "username" => FieldKind::Username,
                "firstStep" => FieldKind::FirstStepName,
                _ => return None,
            };
            let wide = body.boolean("wide")?;
            let rect = rect_of(&body.dict("rect")?)?;
            Some(Msg::Focus { field, wide, rect })
        }
        "left" => exactly(body, &["kind"]).then_some(Msg::Left),
        "gone" => exactly(body, &["kind"]).then_some(Msg::Gone),
        "refused" => exactly(body, &["kind"]).then_some(Msg::Refused),
        "sent" => {
            if !exactly(body, &["kind", "user", "password"]) {
                return None;
            }
            let user = user_at(body, "user", false)?;
            let password = password_at(body, "password")?;
            Some(Msg::Sent { user, password })
        }
        "name" => {
            if !exactly(body, &["kind", "user"]) {
                return None;
            }
            Some(Msg::Name {
                user: user_at(body, "user", true)?,
            })
        }
        _ => None,
    }
}

/// Who posted a message, as WebKit says.
#[derive(Debug, Clone)]
pub(crate) struct Sender {
    pub(crate) main_frame: bool,
    /// The view's tab; `None` for a pending window (or no view).
    pub(crate) tab: Option<TabId>,
    pub(crate) private: bool,
    pub(crate) reader: bool,
    pub(crate) flag_on: bool,
    /// The page the view committed last (`Delegate::committed_page`), not `WKWebView.URL`: during
    /// a provisional load that is the address the view is going to, while the old document is
    /// still there and posting (review H1).
    pub(crate) page: Option<SiteUrl>,
    /// The origin of the document that posted (`frameInfo.securityOrigin`, as it was when it
    /// posted).
    pub(crate) origin: Option<Origin>,
}

/// A document's origin as WebKit gives it (`WKSecurityOrigin`): its port `None` when WebKit says
/// 0 (the scheme's own).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Origin {
    pub(crate) scheme: String,
    pub(crate) host: String,
    pub(crate) port: Option<u16>,
}

/// Is `origin` the origin of `page`: the same scheme, host and port (the scheme's own when left
/// out)?
fn same_origin(origin: &Origin, page: &SiteUrl) -> bool {
    let bare = |h: &str| {
        h.trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase()
    };
    let default = match page.scheme() {
        "http" => 80,
        "https" => 443,
        _ => return false,
    };
    origin.scheme.eq_ignore_ascii_case(page.scheme())
        && page.host_str().map(bare) == Some(bare(&origin.host))
        && page.port_or_known_default() == Some(origin.port.unwrap_or(default))
}

/// The tab and page a message is let in for: the main frame of a tab's view that is not private
/// or a reading view, the flag on, an http or https page that the view committed, and a message
/// posted by that page's origin (a document that is leaving, or one whose message comes after the
/// next commit, is not the page's). `None`: dropped.
pub(crate) fn admits(s: &Sender) -> Option<(TabId, SiteUrl)> {
    if !s.flag_on || !s.main_frame || s.private || s.reader {
        return None;
    }
    let tab = s.tab?;
    let page = s
        .page
        .clone()
        .filter(|p| matches!(p.scheme(), "http" | "https"))?;
    if !s.origin.as_ref().is_some_and(|o| same_origin(o, &page)) {
        return None;
    }
    Some((tab, page))
}

/// A token bucket of `RATE_PER_S` messages a second, `RATE_PER_S` at most at once, on a monotonic
/// clock. Counted in thousandths of a message.
#[derive(Debug, Clone)]
pub(crate) struct Bucket {
    milli: u64,
    at: Instant,
}

/// One message, in the bucket's units.
const ONE: u64 = 1000;

impl Bucket {
    pub(crate) fn new(now: Instant) -> Bucket {
        Bucket {
            milli: RATE_PER_S.saturating_mul(ONE),
            at: now,
        }
    }

    /// May one more message go at `now`? Spends it if so.
    pub(crate) fn take(&mut self, now: Instant) -> bool {
        let ms =
            u64::try_from(now.saturating_duration_since(self.at).as_millis()).unwrap_or(u64::MAX);
        // RATE_PER_S a second is RATE_PER_S thousandths a millisecond.
        let refill = ms.saturating_mul(RATE_PER_S);
        self.milli = self
            .milli
            .saturating_add(refill)
            .min(RATE_PER_S.saturating_mul(ONE));
        if now > self.at {
            self.at = now;
        }
        if self.milli >= ONE {
            self.milli -= ONE;
            true
        } else {
            false
        }
    }
}

/// One password a page sent.
struct Hold {
    id: HoldId,
    tab: TabId,
    site: Site,
    secret: Secret,
    at: Instant,
}

/// The held passwords (see the module docs). Its `Debug` says how many, nothing else.
#[derive(Default)]
pub(crate) struct Holds {
    last: u64,
    held: Vec<Hold>,
}

impl std::fmt::Debug for Holds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Holds({} held)", self.held.len())
    }
}

impl Holds {
    /// Forgets every hold older than `HOLD_MAX` at `now`.
    pub(crate) fn expire(&mut self, now: Instant) {
        self.held
            .retain(|h| now.saturating_duration_since(h.at) < HOLD_MAX);
    }

    /// Holds `secret`, sent by `tab`'s page on `site` at `now`: a new id. The tab's oldest goes
    /// when it has `HOLDS_PER_TAB` already.
    pub(crate) fn hold(&mut self, tab: TabId, site: Site, secret: Secret, now: Instant) -> HoldId {
        self.expire(now);
        while self.held.iter().filter(|h| h.tab == tab).count() >= HOLDS_PER_TAB {
            match self.held.iter().position(|h| h.tab == tab) {
                Some(at) => drop(self.held.remove(at)),
                None => break,
            }
        }
        self.last = self.last.saturating_add(1);
        let id = HoldId(self.last);
        self.held.push(Hold {
            id,
            tab,
            site,
            secret,
            at: now,
        });
        id
    }

    /// `f` on hold `id`'s password, if it is still held at `now`.
    pub(crate) fn with<R>(
        &mut self,
        id: HoldId,
        now: Instant,
        f: impl FnOnce(&Secret) -> R,
    ) -> Option<R> {
        self.expire(now);
        self.held.iter().find(|h| h.id == id).map(|h| f(&h.secret))
    }

    pub(crate) fn drop_hold(&mut self, id: HoldId) {
        self.held.retain(|h| h.id != id);
    }

    pub(crate) fn drop_tab(&mut self, tab: TabId) {
        self.held.retain(|h| h.tab != tab);
    }

    pub(crate) fn clear(&mut self) {
        self.held.clear();
    }

    /// What is held, with no secret: (id, tab, site), oldest first.
    pub(crate) fn list(&self) -> Vec<(HoldId, TabId, Site)> {
        self.held
            .iter()
            .map(|h| (h.id, h.tab, h.site.clone()))
            .collect()
    }
}

// ---- WebKit ------------------------------------------------------------------------------------

/// Is `value` a JavaScript boolean (WebKit hands one over as `__NSCFBoolean`, a number class)?
fn is_bool(value: &AnyObject) -> bool {
    value.downcast_ref::<NSNumber>().is_some() && value.class().name() == c"__NSCFBoolean"
}

/// A message body WebKit handed over.
struct ObjcDict(Retained<NSDictionary>);

impl ObjcDict {
    fn of(value: Retained<AnyObject>) -> Option<ObjcDict> {
        value.downcast::<NSDictionary>().ok().map(ObjcDict)
    }

    fn get(&self, key: &str) -> Option<Retained<AnyObject>> {
        let key = NSString::from_str(key);
        // SAFETY: `self.0` is a live NSDictionary; `objectForKey:` takes an object and answers an
        // object or nil.
        unsafe { msg_send![&*self.0, objectForKey: &*key] }
    }
}

impl Dict for ObjcDict {
    fn len(&self) -> usize {
        self.0.count()
    }

    fn kind(&self, key: &str) -> Kind {
        match self.get(key) {
            None => Kind::Missing,
            Some(v) if v.downcast_ref::<NSString>().is_some() => Kind::Text,
            Some(v) if is_bool(&v) => Kind::Bool,
            Some(v) if v.downcast_ref::<NSNumber>().is_some() => Kind::Number,
            Some(v) if v.downcast_ref::<NSDictionary>().is_some() => Kind::Dict,
            Some(_) => Kind::Other,
        }
    }

    fn units(&self, key: &str, max_units: usize) -> Option<Units> {
        let value = self.get(key)?;
        let s = value.downcast_ref::<NSString>()?;
        let len = s.length();
        if len > max_units {
            return None;
        }
        let mut units = Units(vec![0; len]);
        if len > 0 {
            // SAFETY: `units` holds `len` initialised `u16`s and `0..len` is the whole of `s` (its
            // `length`), so `getCharacters:range:` writes exactly `len` units, all in bounds.
            unsafe {
                s.getCharacters_range(
                    NonNull::from(units.0.as_mut_slice()).cast::<u16>(),
                    NSRange::new(0, len),
                );
            }
        }
        Some(units)
    }

    fn boolean(&self, key: &str) -> Option<bool> {
        let value = self.get(key)?;
        if !is_bool(&value) {
            return None;
        }
        value.downcast_ref::<NSNumber>().map(NSNumber::as_bool)
    }

    fn number(&self, key: &str) -> Option<f32> {
        let value = self.get(key)?;
        if is_bool(&value) {
            return None;
        }
        value.downcast_ref::<NSNumber>().map(NSNumber::as_f32)
    }

    fn dict(&self, key: &str) -> Option<ObjcDict> {
        ObjcDict::of(self.get(key)?)
    }
}

/// The delegate of `web` (ours), retained.
fn delegate_of(web: &WKWebView) -> Option<Retained<Delegate>> {
    // SAFETY: a property read of a live view on the main thread.
    let delegate = unsafe { web.navigationDelegate() }?;
    AsRef::<AnyObject>::as_ref(&*delegate)
        .downcast_ref::<Delegate>()
        .map(Message::retain)
}

/// The page `web` has committed (its delegate's), as a tab's address. Not `WKWebView.URL`, which
/// during a provisional load is the address the view is going to (review H1).
fn page_of(web: &WKWebView) -> Option<SiteUrl> {
    delegate_of(web)?.committed_page()
}

/// The origin of the document a message came from.
fn origin_of(frame: &WKFrameInfo) -> Origin {
    // SAFETY: property reads of a live frame info and its origin on the main thread.
    let (scheme, host, port) = unsafe {
        let origin = frame.securityOrigin();
        (origin.protocol(), origin.host(), origin.port())
    };
    Origin {
        scheme: scheme.to_string(),
        host: host.to_string(),
        port: u16::try_from(port).ok().filter(|p| *p != 0),
    }
}

/// `rect`, in CSS pixels of the viewport, as points of the page view (its top-left): times the
/// view's page zoom.
fn in_points(rect: PageRect, web: &WKWebView) -> PageRect {
    // SAFETY: a property read of a live view on the main thread.
    let zoom = NSNumber::new_f64(unsafe { web.pageZoom() }).as_f32();
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    PageRect {
        x: rect.x * zoom,
        y: rect.y * zoom,
        w: rect.w * zoom,
        h: rect.h * zoom,
    }
}

/// The handler's state: the engine's forms, weakly (the engine owns them).
pub(crate) struct HandlerIvars {
    forms: Weak<Forms>,
}

define_class!(
    // SAFETY: NSObject is a valid superclass with no subclassing rules; the ivars are plain Rust
    // data, only touched on the main thread (`MainThreadOnly`). The protocol method has the exact
    // signature WebKit declares.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemWkFormsHandler"]
    #[ivars = HandlerIvars]
    pub(crate) struct FormsHandler;

    // SAFETY: NSObjectProtocol has no requirements beyond being an NSObject.
    unsafe impl NSObjectProtocol for FormsHandler {}

    // SAFETY: matches `WKScriptMessageHandler`'s declaration (objc2-web-kit's).
    unsafe impl WKScriptMessageHandler for FormsHandler {
        // SAFETY: `- userContentController:didReceiveScriptMessage:`.
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            wk::guard(|| {
                if let Some(forms) = self.ivars().forms.upgrade() {
                    forms.receive(message);
                }
            });
        }
    }
);

impl FormsHandler {
    fn new(mtm: MainThreadMarker, forms: Weak<Forms>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(HandlerIvars { forms });
        // SAFETY: NSObject's `init` on a freshly allocated object whose ivars are set.
        unsafe { msg_send![super(this), init] }
    }
}

/// The engine's forms: the switch, the holds, the rate buckets, and the two scripts and the
/// handler every installed controller shares.
pub(crate) struct Forms {
    /// Itself, for the hold timers.
    me: Weak<Forms>,
    on: Cell<bool>,
    holds: RefCell<Holds>,
    /// The delay of the one-shot timer that drops each new hold (`HOLD_MAX`; shorter in tests).
    hold_life: Cell<Duration>,
    /// Hold timers armed and not fired yet (diagnostics).
    hold_timers: Cell<u64>,
    /// Every message the handler was handed, before any check (diagnostics: what the script posts).
    heard: Cell<u64>,
    buckets: RefCell<HashMap<TabId, Bucket>>,
    world: Retained<WKContentWorld>,
    script: Retained<WKUserScript>,
    passkeys: Retained<WKUserScript>,
    handler: Retained<FormsHandler>,
}

impl Forms {
    pub(crate) fn new(mtm: MainThreadMarker) -> Rc<Forms> {
        // SAFETY: class methods on the main thread with a live name.
        let world = unsafe { WKContentWorld::worldWithName(&NSString::from_str(WORLD), mtm) };
        // SAFETY: a class method on the main thread.
        let page_world = unsafe { WKContentWorld::pageWorld(mtm) };
        // SAFETY: WKUserScript's initializer on fresh allocations with live arguments, on the main
        // thread.
        let (script, passkeys) = unsafe {
            (
                WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                    WKUserScript::alloc(mtm),
                    &NSString::from_str(SCRIPT),
                    WKUserScriptInjectionTime::AtDocumentEnd,
                    true,
                    &world,
                ),
                WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                    WKUserScript::alloc(mtm),
                    &NSString::from_str(PASSKEYS_OFF),
                    WKUserScriptInjectionTime::AtDocumentStart,
                    true,
                    &page_world,
                ),
            )
        };
        Rc::new_cyclic(|weak| Forms {
            me: weak.clone(),
            on: Cell::new(false),
            holds: RefCell::new(Holds::default()),
            hold_life: Cell::new(HOLD_MAX),
            hold_timers: Cell::new(0),
            heard: Cell::new(0),
            buckets: RefCell::new(HashMap::new()),
            world,
            script,
            passkeys,
            handler: FormsHandler::new(mtm, weak.clone()),
        })
    }

    pub(crate) fn on(&self) -> bool {
        self.on.get()
    }

    /// The flag changed: off drops every hold and bucket.
    pub(crate) fn set_on(&self, on: bool) {
        self.on.set(on);
        if !on {
            if let Ok(mut holds) = self.holds.try_borrow_mut() {
                holds.clear();
            }
            if let Ok(mut buckets) = self.buckets.try_borrow_mut() {
                buckets.clear();
            }
        }
    }

    /// `tab`'s view went: its holds and its bucket go too.
    pub(crate) fn forget_tab(&self, tab: TabId) {
        if let Ok(mut holds) = self.holds.try_borrow_mut() {
            holds.drop_tab(tab);
        }
        if let Ok(mut buckets) = self.buckets.try_borrow_mut() {
            buckets.remove(&tab);
        }
    }

    pub(crate) fn holds(&self) -> &RefCell<Holds> {
        &self.holds
    }

    /// Forgets every hold older than `HOLD_MAX` now (every effect the web engine applies does
    /// this: review L3).
    pub(crate) fn expire_holds(&self) {
        if let Ok(mut holds) = self.holds.try_borrow_mut() {
            holds.expire(Instant::now());
        }
    }

    /// Drops `hold` when its life is over, on a one-shot timer of the main run loop, whether or
    /// not anything touches the table by then (review L3). By its id: a monotonic clock stops
    /// while the Mac sleeps, the timer's does not.
    fn drop_later(&self, hold: HoldId) {
        let forms = self.me.clone();
        let tick = RcBlock::new(move |_timer: NonNull<NSTimer>| {
            wk::guard(|| {
                if let Some(forms) = forms.upgrade() {
                    forms
                        .hold_timers
                        .set(forms.hold_timers.get().saturating_sub(1));
                    if let Ok(mut holds) = forms.holds.try_borrow_mut() {
                        holds.drop_hold(hold);
                    }
                }
            });
        });
        self.hold_timers
            .set(self.hold_timers.get().saturating_add(1));
        // SAFETY: the timer is made and added on the main thread's run loop (the handler runs
        // there), so its block, which holds a weak reference only, is called there; the run loop
        // keeps the timer until it has fired once.
        unsafe {
            let timer = NSTimer::timerWithTimeInterval_repeats_block(
                self.hold_life.get().as_secs_f64(),
                false,
                &tick,
            );
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
    }

    /// Is `script` one of ours (the same object, or the same source)?
    fn is_ours(&self, script: &WKUserScript) -> bool {
        if std::ptr::eq(script, &*self.script) || std::ptr::eq(script, &*self.passkeys) {
            return true;
        }
        // SAFETY: property reads of live scripts on the main thread.
        let (theirs, ours, shim) = unsafe {
            (
                script.source(),
                self.script.source(),
                self.passkeys.source(),
            )
        };
        theirs.isEqualToString(&ours) || theirs.isEqualToString(&shim)
    }

    /// Does `controller` have our scripts?
    fn installed_in(&self, controller: &WKUserContentController) -> bool {
        // SAFETY: a property read of a live controller on the main thread.
        let scripts = unsafe { controller.userScripts() };
        scripts.iter().any(|s| self.is_ours(&s))
    }

    /// Puts both scripts and the handler on `controller`, once (WebKit throws when a handler name
    /// is added twice: it is taken off first, which is a no-op when it is not there).
    pub(crate) fn install(&self, controller: &WKUserContentController) {
        if self.installed_in(controller) {
            return;
        }
        let name = NSString::from_str(HANDLER);
        let handler = ProtocolObject::from_ref(&*self.handler);
        // SAFETY: live objects on the main thread; the handler name is removed (a no-op when it is
        // absent) before it is added, so it is never added twice to one controller.
        unsafe {
            controller.addUserScript(&self.passkeys);
            controller.addUserScript(&self.script);
            controller.removeScriptMessageHandlerForName_contentWorld(&name, &self.world);
            controller.addScriptMessageHandler_contentWorld_name(handler, &self.world, &name);
        }
    }

    /// Takes the handler and both scripts off `controller`; every other script stays (they are put
    /// back: WebKit's public API removes user scripts all at once).
    pub(crate) fn uninstall(&self, controller: &WKUserContentController) {
        let name = NSString::from_str(HANDLER);
        // SAFETY: live objects on the main thread; removing a name that is not there is a no-op.
        unsafe { controller.removeScriptMessageHandlerForName_contentWorld(&name, &self.world) };
        // SAFETY: a property read of a live controller on the main thread.
        let scripts = unsafe { controller.userScripts() }.to_vec();
        let keep: Vec<_> = scripts.iter().filter(|s| !self.is_ours(s)).collect();
        if keep.len() == scripts.len() {
            return;
        }
        // SAFETY: live objects on the main thread; the scripts put back are the controller's own.
        unsafe {
            controller.removeAllUserScripts();
            for script in keep {
                controller.addUserScript(script);
            }
        }
    }

    /// One more message from `tab`'s view at `now`: within the rate?
    fn take_token(&self, tab: TabId, now: Instant) -> bool {
        let Ok(mut buckets) = self.buckets.try_borrow_mut() else {
            return false;
        };
        buckets
            .entry(tab)
            .or_insert_with(|| Bucket::new(now))
            .take(now)
    }

    /// A message from a page (see the module docs): checked, then an event for the engine.
    fn receive(&self, message: &WKScriptMessage) {
        self.heard.set(self.heard.get().saturating_add(1));
        // SAFETY: property reads of a live message on the main thread.
        let (frame, web) = unsafe { (message.frameInfo(), message.webView()) };
        // SAFETY: a property read of a live frame info on the main thread.
        let main_frame = unsafe { frame.isMainFrame() };
        let Some(web) = web else {
            return;
        };
        let Some(delegate) = delegate_of(&web) else {
            return;
        };
        let sender = Sender {
            main_frame,
            tab: delegate.tab(),
            private: delegate.is_private(),
            reader: delegate.is_reader(),
            flag_on: self.on.get(),
            page: delegate.committed_page(),
            origin: Some(origin_of(&frame)),
        };
        let Some((tab, page)) = admits(&sender) else {
            return;
        };
        if !self.take_token(tab, Instant::now()) {
            return;
        }
        // SAFETY: a property read of a live message on the main thread.
        let body = unsafe { message.body() };
        let Some(msg) = ObjcDict::of(body).and_then(|body| read_message(&body)) else {
            return;
        };
        let event = match msg {
            Msg::Focus { field, wide, rect } => WebEvent::SignInField {
                tab,
                page,
                kind: field,
                wide,
                rect: in_points(rect, &web),
            },
            Msg::Left => WebEvent::SignInFieldLeft { tab },
            Msg::Gone => WebEvent::SignInFormsGone { tab },
            Msg::Refused => WebEvent::SignInRefused { tab },
            Msg::Name { user } => WebEvent::SignInName { tab, page, user },
            Msg::Sent { user, password } => {
                let Some(site) = Site::of_url(&page) else {
                    return;
                };
                let Ok(mut holds) = self.holds.try_borrow_mut() else {
                    return;
                };
                let hold = holds.hold(tab, site, password, Instant::now());
                drop(holds);
                self.drop_later(hold);
                WebEvent::SignInSent {
                    tab,
                    page,
                    user,
                    hold,
                }
            }
        };
        delegate.send(event);
    }

    /// `VaultCheckSignIn`: asks `web`'s page whether a password box is still there; the answer is
    /// `SignInChecked` (an error or no script: `password_box: true`).
    pub(crate) fn check(&self, web: &WKWebView, tab: TabId, hold: HoldId, events: crate::Events) {
        let done = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
            wk::guard(|| {
                // SAFETY: WebKit passes a valid object or nil, alive for the call.
                let answer = unsafe { result.as_ref() };
                let said_no = error.is_null()
                    && answer.is_some_and(|a| {
                        is_bool(a) && a.downcast_ref::<NSNumber>().is_some_and(|n| !n.as_bool())
                    });
                events(WebEvent::SignInChecked {
                    tab,
                    hold,
                    password_box: !said_no,
                });
            });
        });
        // SAFETY: `web`, the script, the world and the handler are live; no arguments; a nil frame
        // is the main frame; WebKit copies the handler and calls it once, on the main thread.
        unsafe {
            web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                &NSString::from_str(CHECK_SCRIPT),
                None,
                None,
                &self.world,
                Some(&done),
            );
        }
    }

    /// Runs the fill (or, with no `secret`, the first step's name) in `web`'s main frame, the values
    /// as arguments; `done` hears whether the page wrote.
    fn fill(
        &self,
        web: &WKWebView,
        user: &Username,
        secret: Option<&Secret>,
        expected: &str,
        done: Box<dyn FnOnce(bool)>,
    ) {
        let done = Cell::new(Some(done));
        let handler = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
            wk::guard(|| {
                // SAFETY: WebKit passes a valid object or nil, alive for the call.
                let answer = unsafe { result.as_ref() };
                let wrote = error.is_null()
                    && answer.is_some_and(|a| {
                        is_bool(a) && a.downcast_ref::<NSNumber>().is_some_and(NSNumber::as_bool)
                    });
                if let Some(done) = done.take() {
                    done(wrote);
                }
            });
        });
        let user = NSString::from_str(user.as_str());
        let expected = NSString::from_str(expected);
        let script = if secret.is_some() {
            FILL_SCRIPT
        } else {
            NAME_SCRIPT
        };
        {
            // The password's string lives only in this block: made, handed over, dropped.
            let password = secret.map(|s| NSString::from_str(s.expose()));
            let (k_user, k_password, k_expected) = (
                NSString::from_str("user"),
                NSString::from_str("password"),
                NSString::from_str("expected"),
            );
            let arguments: Retained<NSDictionary<NSString, AnyObject>> = match &password {
                Some(password) => NSDictionary::from_slices(
                    &[&*k_user, &*k_password, &*k_expected],
                    &[&*user, &**password, &*expected].map(AsRef::<AnyObject>::as_ref),
                ),
                None => NSDictionary::from_slices(
                    &[&*k_user, &*k_expected],
                    &[&*user, &*expected].map(AsRef::<AnyObject>::as_ref),
                ),
            };
            // SAFETY: `web`, the script, the arguments (strings only, which WebKit takes), the
            // world and the handler are live; a nil frame is the main frame; WebKit copies the
            // arguments and the handler and calls the handler once, on the main thread.
            unsafe {
                web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(script),
                    Some(&arguments),
                    None,
                    &self.world,
                    Some(&handler),
                );
            }
            drop(arguments);
            drop(password);
        }
    }
}

impl WkEngine {
    /// The `passwords` flag changed (`Effect::SetFormsEnabled`): on, new views get the script and
    /// its handler, and so does every live view that is not private (the script from its next
    /// document); off, the handler and the scripts go from every live view and every hold is
    /// dropped.
    pub fn set_forms_enabled(&mut self, on: bool) {
        self.forms.set_on(on);
        for view in self.views.values() {
            if view.reader {
                continue;
            }
            let controller = view.controller();
            if scripts_for(view.private_store.is_some(), on) {
                self.forms.install(&controller);
            } else {
                self.forms.uninstall(&controller);
            }
        }
    }

    /// Is the forms switch on (`set_forms_enabled`)? For tests and diagnostics.
    pub fn forms_enabled(&self) -> bool {
        self.forms.on()
    }

    /// How many messages the forms handler was handed, before any check (each one is a string
    /// WebKit copied across processes). For tests and diagnostics.
    pub fn vault_messages_heard(&self) -> u64 {
        self.forms.heard.get()
    }

    /// How many hold timers are armed and have not fired. For tests and diagnostics.
    pub fn vault_hold_timers(&self) -> u64 {
        self.forms.hold_timers.get()
    }

    /// For tests: the timer that drops each new hold fires after `life` (at most `HOLD_MAX`, so a
    /// hold never lives longer than decision 5 says).
    pub fn set_hold_life(&mut self, life: Duration) {
        self.forms.hold_life.set(life.min(HOLD_MAX));
    }

    /// Fills `tab`'s page on `site`: `user` into an empty name box, and `secret` into the password
    /// box (`None`: a first step, the name only). `Err` (and `done` is not called) when the tab has
    /// no view, is private or a reading view, the flag is off, or its page is not on `site` now;
    /// otherwise the script checks the origin once more when it writes and `done` gets whether it
    /// wrote.
    pub fn vault_fill(
        &self,
        tab: TabId,
        site: &Site,
        user: &Username,
        secret: Option<&Secret>,
        done: Box<dyn FnOnce(bool)>,
    ) -> Result<(), WebError> {
        let view = self.view(tab)?;
        if !scripts_for(view.private_store.is_some(), self.forms.on()) || view.reader {
            return Err(WebError::new("this tab does not fill"));
        }
        let page = page_of(&view.web).filter(|p| Site::of_url(p).as_ref() == Some(site));
        let Some(expected) = page.as_ref().and_then(origin_text) else {
            return Err(WebError::new("the tab is not on that site any more"));
        };
        self.forms.fill(&view.web, user, secret, &expected, done);
        Ok(())
    }

    /// Runs `f` on the password a page sent, held as `hold` (at most 5 minutes), if it is still
    /// held. The secret never leaves this call.
    pub fn vault_with_hold<R>(&self, hold: HoldId, f: impl FnOnce(&Secret) -> R) -> Option<R> {
        self.forms
            .holds()
            .try_borrow_mut()
            .ok()?
            .with(hold, Instant::now(), f)
    }

    /// Forgets the password held as `hold`.
    pub fn vault_drop_hold(&mut self, hold: HoldId) {
        if let Ok(mut holds) = self.forms.holds().try_borrow_mut() {
            holds.drop_hold(hold);
        }
    }

    /// What is held now, with no secret: (hold, tab, site at send time), oldest first. For tests
    /// and diagnostics.
    pub fn vault_holds(&self) -> Vec<(HoldId, TabId, Site)> {
        self.forms
            .holds()
            .try_borrow_mut()
            .map(|mut holds| {
                holds.expire(Instant::now());
                holds.list()
            })
            .unwrap_or_default()
    }

    /// `VaultCheckSignIn`: is a password box still on `tab`'s page? The answer is
    /// `WebEvent::SignInChecked`; with no view to ask (or the flag off), at once and `true`.
    pub(crate) fn check_sign_in(&self, tab: TabId, hold: HoldId) {
        match self.views.get(&tab) {
            Some(view) if self.forms.on() && !view.reader => {
                self.forms
                    .check(&view.web, tab, hold, Rc::clone(&self.events));
            }
            _ => (self.events)(WebEvent::SignInChecked {
                tab,
                hold,
                password_box: true,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn the_names_and_the_scripts() {
        assert_eq!(WORLD, "EmblemVault");
        assert_eq!(HANDLER, "emblemVault");
        assert_ne!(WORLD, crate::eval::WORLD_NAME, "not the Emblem world");
    }

    /// Decision 12's first wall and decision 14 (Task M rows 11 and 24): a private view never, the
    /// flag off never.
    #[test]
    fn scripts_go_only_to_a_view_that_is_not_private_with_the_flag_on() {
        assert!(scripts_for(false, true));
        assert!(!scripts_for(true, true));
        assert!(!scripts_for(false, false));
        assert!(!scripts_for(true, false));
    }

    /// Decision 22: at most 16 KB, and nothing that talks to the network or another window.
    #[test]
    fn the_scripts_are_small_and_send_nothing_anywhere() {
        assert!(SCRIPT.len() <= 16 * 1024, "{} bytes", SCRIPT.len());
        for script in [SCRIPT, PASSKEYS_OFF] {
            for forbidden in [
                "fetch",
                "XMLHttpRequest",
                "sendBeacon",
                "WebSocket",
                "EventSource",
                "importScripts",
                "eval(",
                "Function(",
                "localStorage",
                "sessionStorage",
                "document.cookie",
            ] {
                assert!(!script.contains(forbidden), "{forbidden}");
            }
        }
        // The one post is to our handler.
        assert_eq!(SCRIPT.matches("postMessage").count(), 1);
        assert!(SCRIPT.contains("window.webkit.messageHandlers.emblemVault.postMessage(m)"));
        assert!(!PASSKEYS_OFF.contains("postMessage") && !PASSKEYS_OFF.contains("messageHandlers"));
        // The shim holds nothing of the vault.
        assert!(!PASSKEYS_OFF.contains("__emblemVault") && !PASSKEYS_OFF.contains("emblemVault"));
    }

    /// Decision 22, ruling 2: a frame callback only while a sign-in field has the caret; the
    /// observer is debounced 250 ms then 400 ms (Search's timings); fill re-checks the origin and
    /// never writes into a new-password box.
    #[test]
    fn the_script_keeps_its_costs_and_its_checks() {
        assert_eq!(SCRIPT.matches("requestAnimationFrame(").count(), 1);
        assert!(SCRIPT.contains(
            "if (moving || !judged.verdict || document.activeElement !== judged.el) return;"
        ));
        assert!(SCRIPT.contains("looking = setTimeout(look, 250)"));
        assert!(SCRIPT.contains("}, 400);"));
        assert!(SCRIPT.contains("location.protocol + '//' + location.host === expected"));
        assert!(SCRIPT.contains("if (!here(expected) || typeof user !== 'string' || typeof password !== 'string') return false;"));
        assert!(SCRIPT.contains("if (!both || newPassword(both.pass)) return false;"));
        assert!(
            SCRIPT.contains("if (both.user && !both.user.value && user) put(both.user, user);")
        );
        assert!(
            SCRIPT.contains(
                "Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set"
            )
        );
        assert!(SCRIPT.contains("if (now === said) return;"));
    }

    #[test]
    fn the_fill_takes_its_values_as_arguments() {
        for script in [FILL_SCRIPT, NAME_SCRIPT, CHECK_SCRIPT] {
            assert!(!script.contains('{') && !script.contains('`') && !script.contains('"'));
        }
        assert!(FILL_SCRIPT.contains("fill(user, password, expected)"));
        assert!(NAME_SCRIPT.contains("name(user, expected)"));
        // No script there: the check says a box is still there (nothing saved on doubt).
        assert!(CHECK_SCRIPT.ends_with(": true"));
    }

    /// The fill's script text is one of the two fixed bodies (never built from a value), and the
    /// password's only way out of `fill` is the `password` argument (threat model: no secret in
    /// script source, which WebKit may log, cache or show in the Web Inspector).
    #[test]
    fn the_password_goes_only_into_the_arguments() {
        let src = include_str!("forms.rs");
        let body = src
            .split("    fn fill(\n")
            .nth(1)
            .and_then(|s| s.split("\nimpl WkEngine {").next())
            .unwrap();
        assert!(body.contains(
            "let script = if secret.is_some() {\n            FILL_SCRIPT\n        } else {\n            NAME_SCRIPT\n        };"
        ));
        assert!(body.contains("&NSString::from_str(script),"));
        assert!(
            !body.contains("format!") && !body.contains("concat!") && !body.contains("push_str")
        );
        assert_eq!(
            body.matches(".expose()").count(),
            1,
            "one read of the secret"
        );
        assert!(body.contains("let password = secret.map(|s| NSString::from_str(s.expose()));"));
        assert!(body.contains("&[&*user, &**password, &*expected]"));
    }

    #[test]
    fn the_expected_origin_is_what_location_says() {
        let o = |u: &str| origin_text(&SiteUrl::parse(u).unwrap());
        assert_eq!(
            o("https://www.example.com/login?x"),
            Some("https://www.example.com".into())
        );
        assert_eq!(
            o("http://127.0.0.1:8123/a"),
            Some("http://127.0.0.1:8123".into())
        );
        assert_eq!(
            o("https://example.com:443/"),
            Some("https://example.com".into())
        );
        assert_eq!(
            o("http://example.com:443/"),
            Some("http://example.com:443".into())
        );
        assert_eq!(o("http://[::1]:9/"), Some("http://[::1]:9".into()));
        assert_eq!(o("about:blank"), None);
    }

    // ---- the validator ----------------------------------------------------------------------

    #[derive(Clone, Debug)]
    enum V {
        S(String),
        B(bool),
        N(f32),
        D(Fake),
        Null,
    }

    #[derive(Clone, Debug, Default)]
    struct Fake(BTreeMap<String, V>);

    impl Dict for Fake {
        fn len(&self) -> usize {
            self.0.len()
        }
        fn kind(&self, key: &str) -> Kind {
            match self.0.get(key) {
                None => Kind::Missing,
                Some(V::S(_)) => Kind::Text,
                Some(V::B(_)) => Kind::Bool,
                Some(V::N(_)) => Kind::Number,
                Some(V::D(_)) => Kind::Dict,
                Some(V::Null) => Kind::Other,
            }
        }
        fn units(&self, key: &str, max_units: usize) -> Option<Units> {
            match self.0.get(key) {
                Some(V::S(s)) => {
                    let units: Vec<u16> = s.encode_utf16().collect();
                    (units.len() <= max_units).then_some(Units(units))
                }
                _ => None,
            }
        }
        fn boolean(&self, key: &str) -> Option<bool> {
            match self.0.get(key) {
                Some(V::B(b)) => Some(*b),
                _ => None,
            }
        }
        fn number(&self, key: &str) -> Option<f32> {
            match self.0.get(key) {
                Some(V::N(n)) => Some(*n),
                _ => None,
            }
        }
        fn dict(&self, key: &str) -> Option<Fake> {
            match self.0.get(key) {
                Some(V::D(d)) => Some(d.clone()),
                _ => None,
            }
        }
    }

    fn fake(pairs: &[(&str, V)]) -> Fake {
        Fake(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        )
    }
    fn s(t: &str) -> V {
        V::S(t.to_owned())
    }
    fn rect(x: f32, y: f32, w: f32, h: f32) -> V {
        V::D(fake(&[
            ("x", V::N(x)),
            ("y", V::N(y)),
            ("w", V::N(w)),
            ("h", V::N(h)),
        ]))
    }
    fn focus(field: V, wide: V, r: V) -> Fake {
        fake(&[
            ("kind", s("focus")),
            ("field", field),
            ("wide", wide),
            ("rect", r),
        ])
    }
    fn sent(user: V, password: V) -> Fake {
        fake(&[("kind", s("sent")), ("user", user), ("password", password)])
    }

    #[test]
    fn the_five_messages_are_read() {
        let m = read_message(&focus(
            s("password"),
            V::B(true),
            rect(10.0, 20.0, 240.0, 28.0),
        ));
        assert!(matches!(
            m,
            Some(Msg::Focus { field: FieldKind::Password, wide: true, rect }) if rect == PageRect { x: 10.0, y: 20.0, w: 240.0, h: 28.0 }
        ));
        for (word, kind) in [
            ("username", FieldKind::Username),
            ("firstStep", FieldKind::FirstStepName),
        ] {
            let m = read_message(&focus(s(word), V::B(false), rect(0.0, 0.0, 1.0, 1.0)));
            assert!(matches!(m, Some(Msg::Focus { field, wide: false, .. }) if field == kind));
        }
        assert!(matches!(
            read_message(&fake(&[("kind", s("left"))])),
            Some(Msg::Left)
        ));
        assert!(matches!(
            read_message(&fake(&[("kind", s("gone"))])),
            Some(Msg::Gone)
        ));
        assert!(matches!(
            read_message(&fake(&[("kind", s("refused"))])),
            Some(Msg::Refused)
        ));
        match read_message(&sent(s(" t4-user "), s("Throwaway-Pass-1"))) {
            Some(Msg::Sent { user, password }) => {
                assert_eq!(user.as_str(), "t4-user");
                assert_eq!(password.expose(), "Throwaway-Pass-1");
            }
            other => panic!("{other:?}"),
        }
        // A password-only page sends no name.
        assert!(
            matches!(read_message(&sent(s(""), s("p"))), Some(Msg::Sent { user, .. }) if user.is_empty())
        );
        assert!(matches!(
            read_message(&fake(&[("kind", s("name")), ("user", s("t4-user"))])),
            Some(Msg::Name { user }) if user.as_str() == "t4-user"
        ));
        // The longest allowed.
        let user = "u".repeat(MAX_USER_CHARS);
        let pass = "p".repeat(MAX_PASSWORD_BYTES);
        assert!(read_message(&sent(s(&user), s(&pass))).is_some());
        let r = rect(MAX_RECT, MAX_RECT, MAX_RECT, MAX_RECT);
        assert!(read_message(&focus(s("password"), V::B(true), r)).is_some());
    }

    #[test]
    fn every_malformed_message_is_dropped() {
        let ok_rect = rect(1.0, 2.0, 3.0, 4.0);
        let bad: Vec<(&str, Fake)> = vec![
            ("no kind", fake(&[("user", s("a"))])),
            ("kind not a string", fake(&[("kind", V::N(1.0))])),
            ("unknown kind", fake(&[("kind", s("submit"))])),
            ("kind case", fake(&[("kind", s("Left"))])),
            ("an extra key", fake(&[("kind", s("left")), ("x", s("y"))])),
            (
                "gone with an extra key",
                fake(&[("kind", s("gone")), ("tab", V::N(1.0))]),
            ),
            (
                "refused with an extra key",
                fake(&[("kind", s("refused")), ("user", s("a"))]),
            ),
            (
                "focus: unknown field",
                focus(s("search"), V::B(true), ok_rect.clone()),
            ),
            (
                "focus: field not a string",
                focus(V::N(1.0), V::B(true), ok_rect.clone()),
            ),
            (
                "focus: wide a number",
                focus(s("password"), V::N(1.0), ok_rect.clone()),
            ),
            (
                "focus: wide a string",
                focus(s("password"), s("true"), ok_rect.clone()),
            ),
            (
                "focus: rect missing",
                fake(&[
                    ("kind", s("focus")),
                    ("field", s("password")),
                    ("wide", V::B(true)),
                ]),
            ),
            (
                "focus: rect null",
                focus(s("password"), V::B(true), V::Null),
            ),
            (
                "focus: rect a string",
                focus(s("password"), V::B(true), s("0,0,1,1")),
            ),
            (
                "focus: rect NaN",
                focus(s("password"), V::B(true), rect(f32::NAN, 0.0, 1.0, 1.0)),
            ),
            (
                "focus: rect infinite",
                focus(
                    s("password"),
                    V::B(true),
                    rect(0.0, f32::INFINITY, 1.0, 1.0),
                ),
            ),
            (
                "focus: rect negative",
                focus(s("password"), V::B(true), rect(-1.0, 0.0, 1.0, 1.0)),
            ),
            (
                "focus: rect too big",
                focus(
                    s("password"),
                    V::B(true),
                    rect(0.0, 0.0, MAX_RECT + 1.0, 1.0),
                ),
            ),
            (
                "focus: rect a bool",
                focus(
                    s("password"),
                    V::B(true),
                    V::D(fake(&[
                        ("x", V::B(true)),
                        ("y", V::N(0.0)),
                        ("w", V::N(1.0)),
                        ("h", V::N(1.0)),
                    ])),
                ),
            ),
            (
                "focus: rect an extra key",
                focus(
                    s("password"),
                    V::B(true),
                    V::D(fake(&[
                        ("x", V::N(0.0)),
                        ("y", V::N(0.0)),
                        ("w", V::N(1.0)),
                        ("h", V::N(1.0)),
                        ("z", V::N(0.0)),
                    ])),
                ),
            ),
            (
                "focus: rect missing h",
                focus(
                    s("password"),
                    V::B(true),
                    V::D(fake(&[
                        ("x", V::N(0.0)),
                        ("y", V::N(0.0)),
                        ("w", V::N(1.0)),
                    ])),
                ),
            ),
            (
                "sent: no password",
                fake(&[("kind", s("sent")), ("user", s("a"))]),
            ),
            ("sent: empty password", sent(s("a"), s(""))),
            (
                "sent: password too long",
                sent(s("a"), s(&"p".repeat(MAX_PASSWORD_BYTES + 1))),
            ),
            (
                "sent: password too many bytes",
                sent(s("a"), s(&"\u{e9}".repeat(MAX_PASSWORD_BYTES / 2 + 1))),
            ),
            ("sent: password a number", sent(s("a"), V::N(1234.0))),
            (
                "sent: password with a control",
                sent(s("a"), s("pa\u{0}ss")),
            ),
            ("sent: password with a newline", sent(s("a"), s("pa\nss"))),
            (
                "sent: user too long",
                sent(s(&"u".repeat(MAX_USER_CHARS + 1)), s("p")),
            ),
            ("sent: user with a control", sent(s("a\u{7}b"), s("p"))),
            ("sent: user a bool", sent(V::B(false), s("p"))),
            (
                "sent: user missing",
                fake(&[("kind", s("sent")), ("password", s("p"))]),
            ),
            (
                "name: empty",
                fake(&[("kind", s("name")), ("user", s("   "))]),
            ),
            (
                "name: a number",
                fake(&[("kind", s("name")), ("user", V::N(3.0))]),
            ),
            (
                "name: too long",
                fake(&[
                    ("kind", s("name")),
                    ("user", s(&"u".repeat(MAX_USER_CHARS + 1))),
                ]),
            ),
        ];
        for (what, body) in bad {
            assert!(read_message(&body).is_none(), "{what}");
        }
    }

    /// Half a surrogate pair (which a page's JavaScript string can hold) is refused, not mended.
    #[test]
    fn a_lone_surrogate_is_refused() {
        struct Lone;
        impl Dict for Lone {
            fn len(&self) -> usize {
                3
            }
            fn kind(&self, _: &str) -> Kind {
                Kind::Text
            }
            fn units(&self, key: &str, _: usize) -> Option<Units> {
                Some(Units(match key {
                    "kind" => "sent".encode_utf16().collect(),
                    "user" => vec![0x61],
                    _ => vec![0x70, 0xd83d],
                }))
            }
            fn boolean(&self, _: &str) -> Option<bool> {
                None
            }
            fn number(&self, _: &str) -> Option<f32> {
                None
            }
            fn dict(&self, _: &str) -> Option<Lone> {
                None
            }
        }
        assert!(read_message(&Lone).is_none());
    }

    fn origin(scheme: &str, host: &str, port: Option<u16>) -> Option<Origin> {
        Some(Origin {
            scheme: scheme.to_owned(),
            host: host.to_owned(),
            port,
        })
    }

    fn sender() -> Sender {
        Sender {
            main_frame: true,
            tab: Some(TabId(3)),
            private: false,
            reader: false,
            flag_on: true,
            page: Some(SiteUrl::parse("https://example.com/login").unwrap()),
            origin: origin("https", "example.com", None),
        }
    }

    /// Review H1: the message is the committed page's only when the document that posted it is of
    /// that page's origin (a page that is leaving, or a message that comes after the next commit,
    /// is dropped).
    #[test]
    fn a_message_from_another_origin_than_the_committed_page_is_dropped() {
        let from = |o: Option<Origin>| {
            admits(&Sender {
                origin: o,
                ..sender()
            })
            .is_some()
        };
        assert!(from(origin("https", "example.com", None)));
        assert!(from(origin("https", "EXAMPLE.com", None)), "hosts by case");
        assert!(
            from(origin("https", "example.com", Some(443))),
            "the scheme's own port"
        );
        assert!(!from(origin("https", "bank.example", None)), "another host");
        assert!(!from(origin("http", "example.com", None)), "another scheme");
        assert!(
            !from(origin("https", "example.com", Some(8443))),
            "another port"
        );
        assert!(
            !from(origin("https", "www.example.com", None)),
            "not the site: the origin"
        );
        assert!(!from(None), "no origin");
        let local = |page: &str, o: Option<Origin>| {
            admits(&Sender {
                page: SiteUrl::parse(page).ok(),
                origin: o,
                ..sender()
            })
            .is_some()
        };
        assert!(local(
            "http://127.0.0.1:8123/a",
            origin("http", "127.0.0.1", Some(8123))
        ));
        assert!(!local(
            "http://127.0.0.1:8123/a",
            origin("http", "localhost", Some(8123))
        ));
        assert!(local("http://[::1]:9/", origin("http", "::1", Some(9))));
    }

    /// Review L2: the script sends nothing longer than the handler takes (and the handler's own
    /// limits stay the backstop). A user name of `MAX_USER_CHARS` characters is at most twice as
    /// many UTF-16 units; a password of `MAX_PASSWORD_BYTES` bytes at most as many units.
    #[test]
    fn the_script_caps_what_it_posts_at_the_handlers_limits() {
        assert!(SCRIPT.contains(&format!("m.user.length > {}", MAX_USER_CHARS * 2)));
        assert!(SCRIPT.contains(&format!("m.password.length > {}", MAX_PASSWORD_BYTES)));
        assert!(SCRIPT.contains("if (!fits(m)) return;"));
    }

    /// Decision 11 and Task M row 26: who may post.
    #[test]
    fn only_the_main_frame_of_a_tab_that_is_not_private_with_the_flag_on_is_heard() {
        assert_eq!(
            admits(&sender()).map(|(t, p)| (t, p.as_str().to_owned())),
            Some((TabId(3), "https://example.com/login".to_owned()))
        );
        let http = Sender {
            page: Some(SiteUrl::parse("http://127.0.0.1:8123/").unwrap()),
            origin: origin("http", "127.0.0.1", Some(8123)),
            ..sender()
        };
        assert!(admits(&http).is_some());
        let refused = [
            (
                "a frame",
                Sender {
                    main_frame: false,
                    ..sender()
                },
            ),
            (
                "a pending window",
                Sender {
                    tab: None,
                    ..sender()
                },
            ),
            (
                "a private tab",
                Sender {
                    private: true,
                    ..sender()
                },
            ),
            (
                "a reading view",
                Sender {
                    reader: true,
                    ..sender()
                },
            ),
            (
                "the flag off",
                Sender {
                    flag_on: false,
                    ..sender()
                },
            ),
            (
                "no page",
                Sender {
                    page: None,
                    ..sender()
                },
            ),
            (
                "a file page",
                Sender {
                    page: SiteUrl::parse("file:///tmp/x.html").ok(),
                    ..sender()
                },
            ),
            (
                "about:blank",
                Sender {
                    page: SiteUrl::parse("about:blank").ok(),
                    ..sender()
                },
            ),
        ];
        for (what, s) in refused {
            assert!(admits(&s).is_none(), "{what}");
        }
    }

    /// At most 20 a second, refilled with time, never more than 20 at once.
    #[test]
    fn the_rate_is_capped_at_twenty_a_second() {
        let t0 = Instant::now();
        let mut b = Bucket::new(t0);
        let burst = (0..100).filter(|_| b.take(t0)).count();
        assert_eq!(burst, 20);
        assert!(
            !b.take(t0 + Duration::from_millis(10)),
            "a fifth of one is not one"
        );
        assert!(b.take(t0 + Duration::from_millis(50)), "one per 50 ms");
        assert!(!b.take(t0 + Duration::from_millis(50)));
        // A long quiet fills it to 20, not more.
        let later = t0 + Duration::from_secs(60);
        assert_eq!((0..100).filter(|_| b.take(later)).count(), 20);
        // A steady 20 a second over 5 s goes through; 40 a second is half dropped.
        let mut steady = Bucket::new(t0);
        let mut fast = Bucket::new(t0);
        let (mut a, mut c) = (0, 0);
        for i in 1..=200_u64 {
            if steady.take(t0 + Duration::from_millis(i * 50)) {
                a += 1;
            }
            if fast.take(t0 + Duration::from_millis(i * 25)) {
                c += 1;
            }
        }
        assert_eq!(a, 200);
        assert!((100..=125).contains(&c), "{c}");
        // A clock that went backwards gives nothing back and takes nothing.
        let mut back = Bucket::new(t0 + Duration::from_secs(1));
        assert!(back.take(t0));
    }

    fn site(text: &str) -> Site {
        Site::parse(text).unwrap()
    }

    #[test]
    fn holds_expire_after_five_minutes_and_a_tab_keeps_eight() {
        let t0 = Instant::now();
        let mut holds = Holds::default();
        let a = holds.hold(
            TabId(1),
            site("https://a.test"),
            Secret::new("Throwaway-Pass-1".into()),
            t0,
        );
        assert_eq!(
            holds.with(a, t0, |s| s.expose().to_owned()).as_deref(),
            Some("Throwaway-Pass-1")
        );
        let almost = t0 + HOLD_MAX - Duration::from_millis(1);
        assert!(holds.with(a, almost, |_| ()).is_some());
        assert!(
            holds.with(a, t0 + HOLD_MAX, |_| ()).is_none(),
            "five minutes is too old"
        );
        assert!(holds.list().is_empty(), "and it is gone");

        // Eight per tab: the ninth drops the tab's oldest, another tab's stay.
        let other = holds.hold(
            TabId(2),
            site("https://b.test"),
            Secret::new("x".into()),
            t0,
        );
        let ids: Vec<HoldId> = (0..9)
            .map(|i| {
                holds.hold(
                    TabId(1),
                    site("https://a.test"),
                    Secret::new(format!("p{i}")),
                    t0,
                )
            })
            .collect();
        let held: Vec<HoldId> = holds.list().iter().map(|h| h.0).collect();
        assert_eq!(held.len(), 9);
        assert!(!held.contains(&ids[0]) && held.contains(&ids[8]) && held.contains(&other));
        assert_eq!(
            holds.list().iter().filter(|h| h.1 == TabId(1)).count(),
            HOLDS_PER_TAB
        );
        // Ids are never reused.
        let mut unique = held.clone();
        unique.dedup();
        assert_eq!(unique.len(), held.len());
        assert!(ids.windows(2).all(|w| w[0] < w[1]));
        // The site is the one at send time.
        assert!(
            holds
                .list()
                .iter()
                .any(|h| h.0 == other && h.2 == site("https://b.test"))
        );

        holds.drop_hold(ids[8]);
        assert!(holds.with(ids[8], t0, |_| ()).is_none());
        holds.drop_tab(TabId(1));
        assert_eq!(holds.list().len(), 1);
        holds.clear();
        assert!(holds.list().is_empty());
        assert_eq!(format!("{holds:?}"), "Holds(0 held)");
    }

    #[test]
    fn a_message_debug_shows_no_secret() {
        let m = read_message(&sent(s("t4-user"), s("Throwaway-Pass-1"))).unwrap();
        let text = format!("{m:?}");
        assert!(
            !text.contains("t4-user") && !text.contains("Throwaway"),
            "{text}"
        );
    }
}
