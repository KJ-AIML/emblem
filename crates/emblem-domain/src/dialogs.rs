//! Dialogs held per tab (the adapter checklist): a page's `alert`, `confirm` and `prompt`, a
//! sign-in a site asks for (HTTP Basic or Digest), a certificate the system does not trust, and
//! "open this app?" for a link to another app.
//!
//! - **Held per tab.** A dialog waits on its own tab (`Tab::dialogs`, runtime only, at most
//!   `DIALOG_CAP`; past it a new one is answered with a cancel at once). Only the selected tab's
//!   first dialog is shown (`BrowserState::shown_dialog`), so a page in a background tab can never
//!   put a question in front of the page the person is looking at; it waits until its tab is
//!   selected. A page that calls `alert` in a loop waits on its first one, and the queue never
//!   grows past the cap.
//! - **Never blocks.** The web engine keeps WebKit's completion handler and answers it later, when
//!   the person answers (`Effect::AnswerDialog`), or with a cancel when the tab closes, crashes,
//!   navigates or its view goes: always exactly once.
//! - **Certificates (inv §5).** A certificate error is excused without a word only for the
//!   machine itself: `localhost`, `127.0.0.0/8` and `::1` (`cert_excused`). Anything else asks;
//!   **Visit anyway (this site)** lets the site's registrable domain through for the rest of this
//!   run only (`BrowserState::cert_bypass`): it is never written.
//! - **Camera and microphone (#80).** A page that asks for them waits as `Permission`, behind
//!   the `site_permissions` flag (off: refused at once, as before). **Allow** lets the site (its
//!   exact host, `capture_site`) use what it asked for: written in `Settings::camera_sites` /
//!   `microphone_sites` from a normal tab, for this run only from a private one
//!   (`BrowserState::capture_allow`). **Don't allow** answers this request only.
//! - **Secrets.** The password of a sign-in travels as a `Secret`, whose `Debug` never shows it,
//!   and is never in the state or an event: it goes from the answer straight to the web engine.

use std::borrow::Cow;
use std::fmt;

use emblem_primitives::{DialogId, SiteUrl};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::popups::ExternalUrl;

/// At most this many dialogs wait on one tab; past it a new one is answered with a cancel.
pub const DIALOG_CAP: usize = 5;

/// The longest text of a dialog that is kept (characters): a page's message, a prompt's default,
/// a realm. The rest is cut off with an ellipsis, so a page cannot fill the window with one.
pub const MAX_TEXT: usize = 1_000;

/// The longest answer to a `prompt`, or user name or password, that is taken (bytes).
pub const MAX_ANSWER: usize = 16 * 1024;

/// What a dialog asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum DialogKind {
    /// `alert(message)`: OK.
    Alert { message: String },
    /// `confirm(message)`: OK or Cancel.
    Confirm { message: String },
    /// `prompt(message, default)`: a line of text, or Cancel.
    Prompt { message: String, default: String },
    /// A site asks for a user name and password (HTTP Basic or Digest) for `realm` on `host`.
    BasicAuth { realm: String, host: String },
    /// The site's certificate is not trusted: **Go back** or **Visit anyway (this site)**.
    CertError { summary: String },
    /// "Open <app> to handle this link?": a link for another app that is not `mailto:` or
    /// `tel:`, after a gesture. The engine's own (no page waits on it).
    External { url: ExternalUrl },
    /// "<site> wants to download “<name>”": a page started a download without a gesture (a
    /// script's `location = …` to an attachment). **Download** or **Cancel**; **Download** lets
    /// that site download without asking for the rest of the run, in tabs of the same privacy.
    Download { site: String, name: String },
    /// "<site> wants to use your camera / microphone / camera and microphone": a page called
    /// `getUserMedia` (#80). **Allow** or **Don't allow**; **Allow** lets that site use them from
    /// then on (`Settings::camera_sites`, `microphone_sites`; a private tab's, this run only).
    Permission { what: Capture },
}

/// What a page asks to capture: one device, or both at once (WebKit asks for both in one request;
/// WebView2 asks once per device).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Capture {
    Camera,
    Microphone,
    CameraAndMicrophone,
}

/// One capture device, as the person allows it per site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Device {
    Camera,
    Microphone,
}

impl Capture {
    /// The devices it asks for.
    pub fn devices(self) -> &'static [Device] {
        match self {
            Capture::Camera => &[Device::Camera],
            Capture::Microphone => &[Device::Microphone],
            Capture::CameraAndMicrophone => &[Device::Camera, Device::Microphone],
        }
    }

    /// The words the window uses: "camera", "microphone", "camera and microphone".
    pub fn words(self) -> &'static str {
        match self {
            Capture::Camera => "camera",
            Capture::Microphone => "microphone",
            Capture::CameraAndMicrophone => "camera and microphone",
        }
    }
}

/// The site a capture choice is kept for: the exact host of `origin` in the form every host list of
/// the settings holds (`shield::plain_host`: lower case, no trailing dot), so `meet.google.com`,
/// not `google.com`: a choice for one host never lets another of the same domain in. `None` for an
/// origin with no such host (a `file:` or opaque frame, an IPv6 literal): such a page is refused.
pub fn capture_site(origin: &SiteUrl) -> Option<String> {
    crate::shield::plain_host(origin.host_str()?)
}

impl DialogKind {
    /// Its name on the wire, as `window.probe` lists it.
    pub fn name(&self) -> &'static str {
        match self {
            DialogKind::Alert { .. } => "alert",
            DialogKind::Confirm { .. } => "confirm",
            DialogKind::Prompt { .. } => "prompt",
            DialogKind::BasicAuth { .. } => "basicAuth",
            DialogKind::CertError { .. } => "certError",
            DialogKind::External { .. } => "external",
            DialogKind::Download { .. } => "download",
            DialogKind::Permission { .. } => "permission",
        }
    }

    /// Does a page (the web engine's completion handler) wait for the answer? Every kind but
    /// `External`.
    pub fn from_page(&self) -> bool {
        !matches!(self, DialogKind::External { .. })
    }

    /// Does the page's own script stand still until it is answered (`alert`, `confirm`, `prompt`)?
    /// Nothing can be read or done in the page meanwhile.
    pub fn stops_the_page(&self) -> bool {
        matches!(
            self,
            DialogKind::Alert { .. } | DialogKind::Confirm { .. } | DialogKind::Prompt { .. }
        )
    }

    /// The same, with every text cut to `MAX_TEXT` characters (`clip`).
    pub fn clipped(self) -> DialogKind {
        match self {
            DialogKind::Alert { message } => DialogKind::Alert {
                message: clip(&message),
            },
            DialogKind::Confirm { message } => DialogKind::Confirm {
                message: clip(&message),
            },
            DialogKind::Prompt { message, default } => DialogKind::Prompt {
                message: clip(&message),
                default: clip(&default),
            },
            DialogKind::BasicAuth { realm, host } => DialogKind::BasicAuth {
                realm: clip(&realm),
                host: clip(&host),
            },
            DialogKind::CertError { summary } => DialogKind::CertError {
                summary: clip(&summary),
            },
            external @ DialogKind::External { .. } => external,
            DialogKind::Download { site, name } => DialogKind::Download {
                site: clip(&site),
                name: clip(&name),
            },
            permission @ DialogKind::Permission { .. } => permission,
        }
    }
}

/// `text` cut to `MAX_TEXT` characters, with "…" when something was cut.
pub fn clip(text: &str) -> String {
    match text.char_indices().nth(MAX_TEXT) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

/// One dialog waiting on a tab: its id (the web engine's for a page's, the engine's for
/// `External`), what it asks, and the site that asks (`origin`: the frame's origin for a page's
/// dialog, the server for a sign-in or a certificate, the page for `External`), which the window
/// names so a page cannot pass its words off as the browser's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dialog {
    pub id: DialogId,
    pub kind: DialogKind,
    pub origin: SiteUrl,
}

/// Adds `dialog` to a tab's queue. `false` (and the queue unchanged) when it holds `DIALOG_CAP`
/// already, or a dialog with that id.
pub fn push_dialog(queue: &mut Vec<Dialog>, dialog: Dialog) -> bool {
    if queue.len() >= DIALOG_CAP || queue.iter().any(|d| d.id == dialog.id) {
        return false;
    }
    queue.push(dialog);
    true
}

/// A password, or anything else that must never be shown: its `Debug` is `Secret(<redacted>)`.
/// It goes from the person's answer to the web engine and nowhere else (never in the state, an
/// event or a log). On the wire it is the plain string.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Secret {
        Secret(s.into())
    }

    /// The text itself, for the one place that needs it (the web engine's credential).
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Secret)
    }
}

impl JsonSchema for Secret {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Secret")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "maxLength": MAX_ANSWER,
            "description": "A password: never shown, logged or stored.",
        })
    }
}

/// The person's answer to a dialog. On the wire: `"accept"`, `"cancel"`, `{"text": "…"}` or
/// `{"credentials": {"user": "…", "password": "…"}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum DialogAnswer {
    /// OK, **Open**, **Visit anyway (this site)**; for a `prompt`, OK with its default text.
    Accept,
    /// Cancel, **Go back**, the window's close; what a dialog is answered with when nobody can.
    Cancel,
    /// A `prompt`'s OK with this text.
    Text(String),
    /// A sign-in.
    Credentials { user: String, password: Secret },
}

impl DialogAnswer {
    /// May `kind` be answered with this? `Accept` and `Cancel` fit every kind but a sign-in,
    /// which takes `Credentials` or `Cancel`; `Text` fits a `prompt` only, `Credentials` a
    /// sign-in only; and no text may be longer than `MAX_ANSWER`.
    pub fn fits(&self, kind: &DialogKind) -> bool {
        match (self, kind) {
            (DialogAnswer::Cancel, _) => true,
            (DialogAnswer::Accept, DialogKind::BasicAuth { .. }) => false,
            (DialogAnswer::Accept, _) => true,
            (DialogAnswer::Text(text), DialogKind::Prompt { .. }) => text.len() <= MAX_ANSWER,
            (DialogAnswer::Credentials { user, password }, DialogKind::BasicAuth { .. }) => {
                user.len() <= MAX_ANSWER && password.len() <= MAX_ANSWER
            }
            _ => false,
        }
    }
}

/// Is a certificate error for `host` excused without asking (inv §5)? Only for this machine:
/// `localhost` (any case, one trailing dot allowed), an IPv4 address in `127.0.0.0/8` (four
/// decimal parts), and `::1` (bracketed or not, in any of its spellings). Nothing else: not a
/// name under `localhost`, not a name that merely starts with `127.`, not `0.0.0.0`.
pub fn cert_excused(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Some(parts) = ipv4(host) {
        return parts[0] == 127;
    }
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    ipv6(bare) == Some([0, 0, 0, 0, 0, 0, 0, 1])
}

/// `s` as a dotted-quad IPv4 address: four decimal parts of 0 to 255, no sign, no leading zero.
fn ipv4(s: &str) -> Option<[u8; 4]> {
    let mut out = [0_u8; 4];
    let mut parts = s.split('.');
    for slot in &mut out {
        let part = parts.next()?;
        let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        if !digits || (part.len() > 1 && part.starts_with('0')) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// `s` as an IPv6 address in hex groups (at most one `::`), without a zone or an embedded IPv4
/// part (neither is loopback in the sense `cert_excused` means).
fn ipv6(s: &str) -> Option<[u16; 8]> {
    let groups = |part: &str| -> Option<Vec<u16>> {
        if part.is_empty() {
            return Some(Vec::new());
        }
        part.split(':')
            .map(|g| {
                let hex = !g.is_empty() && g.len() <= 4 && g.bytes().all(|b| b.is_ascii_hexdigit());
                hex.then(|| u16::from_str_radix(g, 16).ok()).flatten()
            })
            .collect()
    };
    let mut out = [0_u16; 8];
    match s.split_once("::") {
        Some((head, tail)) => {
            let (head, tail) = (groups(head)?, groups(tail)?);
            if head.len() + tail.len() > 7 {
                return None;
            }
            out[..head.len()].copy_from_slice(&head);
            out[8 - tail.len()..].copy_from_slice(&tail);
        }
        None => {
            let all = groups(s)?;
            if all.len() != 8 {
                return None;
            }
            out.copy_from_slice(&all);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    fn alert(id: u64) -> Dialog {
        Dialog {
            id: DialogId(id),
            kind: DialogKind::Alert {
                message: "hi".to_owned(),
            },
            origin: url("https://a.example/"),
        }
    }

    #[test]
    fn cert_excused_table() {
        let table: &[(&str, bool)] = &[
            ("localhost", true),
            ("LOCALHOST", true),
            ("localhost.", true),
            ("127.0.0.1", true),
            ("127.0.0.0", true),
            ("127.255.255.255", true),
            ("127.1.2.3", true),
            ("::1", true),
            ("[::1]", true),
            ("0:0:0:0:0:0:0:1", true),
            ("0000:0000:0000:0000:0000:0000:0000:0001", true),
            ("0::1", true),
            ("::0:1", true),
            // Not this machine, or not certainly.
            ("", false),
            ("sub.localhost", false),
            ("localhost.example.com", false),
            ("mylocalhost", false),
            ("localhost..", false),
            ("127.0.0.1.nip.io", false),
            ("127.1", false),
            ("127.0.0.01", false),
            ("127.0.0.256", false),
            ("+127.0.0.1", false),
            ("128.0.0.1", false),
            ("126.255.255.255", false),
            ("0.0.0.0", false),
            ("10.0.0.1", false),
            ("::", false),
            ("::2", false),
            ("1::1", false),
            ("::ffff:127.0.0.1", false),
            ("::1%lo0", false),
            ("[::1", false),
            ("1:1:1:1:1:1:1:1:1", false),
            ("example.com", false),
        ];
        for (host, want) in table {
            assert_eq!(cert_excused(host), *want, "{host:?}");
        }
    }

    #[test]
    fn basic_auth_password_never_in_debug() {
        let answer = DialogAnswer::Credentials {
            user: "ann".to_owned(),
            password: Secret::new("hunter2-very-secret"),
        };
        let shown = format!("{answer:?} {answer:#?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(
            shown.contains("ann") && shown.contains("<redacted>"),
            "{shown}"
        );
        // On the wire it is the plain string (the web engine needs it).
        let json = serde_json::to_value(&answer).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "credentials": { "user": "ann", "password": "hunter2-very-secret" } })
        );
        let back: DialogAnswer = serde_json::from_value(json).unwrap();
        assert_eq!(back, answer);
        if let DialogAnswer::Credentials { password, .. } = back {
            assert_eq!(password.expose(), "hunter2-very-secret");
        }
    }

    #[test]
    fn answers_have_a_short_wire_form_and_fit_their_kind() {
        let accept: DialogAnswer = serde_json::from_value(serde_json::json!("accept")).unwrap();
        assert_eq!(accept, DialogAnswer::Accept);
        let text: DialogAnswer =
            serde_json::from_value(serde_json::json!({ "text": "x" })).unwrap();
        assert_eq!(text, DialogAnswer::Text("x".to_owned()));
        let prompt = DialogKind::Prompt {
            message: "m".to_owned(),
            default: "d".to_owned(),
        };
        let auth = DialogKind::BasicAuth {
            realm: "r".to_owned(),
            host: "h".to_owned(),
        };
        let creds = DialogAnswer::Credentials {
            user: "u".to_owned(),
            password: Secret::new("p"),
        };
        assert!(text.fits(&prompt) && accept.fits(&prompt) && DialogAnswer::Cancel.fits(&auth));
        assert!(creds.fits(&auth) && !creds.fits(&prompt) && !accept.fits(&auth));
        assert!(!text.fits(&alert(1).kind));
        let long = DialogAnswer::Text("x".repeat(MAX_ANSWER + 1));
        assert!(!long.fits(&prompt));
        for bad in [
            serde_json::json!("nope"),
            serde_json::json!({ "text": 1 }),
            serde_json::json!({ "credentials": { "user": "u" } }),
        ] {
            assert!(
                serde_json::from_value::<DialogAnswer>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_queue_is_capped_and_ids_are_unique() {
        let mut q = Vec::new();
        for n in 1..=7 {
            let fitted = push_dialog(&mut q, alert(n));
            assert_eq!(fitted, n <= 5, "{n}");
        }
        assert_eq!(q.len(), DIALOG_CAP);
        q.remove(0);
        assert!(!push_dialog(&mut q, alert(3)), "already there");
        assert!(push_dialog(&mut q, alert(9)));
    }

    #[test]
    fn long_texts_are_clipped() {
        let long = "é".repeat(MAX_TEXT + 10);
        let kind = DialogKind::Alert { message: long }.clipped();
        let DialogKind::Alert { message } = kind else {
            return assert_eq!(kind.name(), "alert");
        };
        assert_eq!(message.chars().count(), MAX_TEXT + 1);
        assert!(message.ends_with('…'));
        assert_eq!(clip("short"), "short");
    }

    #[test]
    fn kinds_have_names_and_only_external_is_the_engines() {
        let ext = DialogKind::External {
            url: ExternalUrl::parse("zoommtg://zoom.us/join").unwrap(),
        };
        assert_eq!(ext.name(), "external");
        assert!(!ext.from_page());
        assert_eq!(alert(1).kind.name(), "alert");
        assert!(alert(1).kind.from_page());
        let wire = serde_json::to_value(&alert(1).kind).unwrap();
        assert_eq!(wire, serde_json::json!({ "alert": { "message": "hi" } }));
    }
}
