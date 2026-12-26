//! Page dialogs, HTTP Basic Auth, and server certificate challenges held on WebView2
//! (P7 W2-B, mirrors `emblem-web-wk::dialog` and `emblem_domain::dialogs`).
//!
//! Every WebView2 dialog/auth/certificate callback takes an `ICoreWebView2Deferral` and returns
//! immediately without blocking the UI thread:
//! - Held in [`Desk`] under a new `DialogId` (`1..`, strictly below `DialogId::ENGINE_FIRST`).
//! - Answered **exactly once** by [`Desk::answer`] (`Effect::AnswerDialog`), or cancelled by
//!   [`Desk::answer_all_of`] (navigation, commit, crash, destroy) or [`Once::drop`] (wrapped in
//!   `wv::guard` so no COM deferral is ever left uncompleted).
//! - Bounded to [`MAX_PER_VIEW`] per view; duplicate certificate challenges for the same
//!   `(surface, host:port)` coalesce into one dialog and settle together.
//! - Certificates: `localhost`, `127.0.0.0/8`, and `::1` (`dialogs::cert_excused`) and
//!   run-scoped per-privacy **Visit anyway** sites (`Desk::bypassed`) pass automatically;
//!   subresource certificate errors for non-matching hosts are silently cancelled.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use emblem_domain::{DialogAnswer, popups};
use emblem_primitives::{DialogId, SiteUrl, SurfaceId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PERMISSION_STATE_ALLOW, COREWEBVIEW2_PERMISSION_STATE_DENY,
    COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW,
    COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL, COREWEBVIEW2_WEB_ERROR_STATUS,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED,
    ICoreWebView2BasicAuthenticationRequestedEventArgs, ICoreWebView2Deferral,
    ICoreWebView2DownloadStartingEventArgs, ICoreWebView2PermissionRequestedEventArgs,
    ICoreWebView2ScriptDialogOpeningEventArgs,
    ICoreWebView2ServerCertificateErrorDetectedEventArgs,
};
use windows::core::{HSTRING, PCWSTR};

use crate::{nav, wv};

/// Maximum waiting dialogs per view (backstop behind `emblem_domain::dialogs::DIALOG_CAP`).
pub const MAX_PER_VIEW: usize = 16;

/// Which kind of JavaScript dialog `ICoreWebView2ScriptDialogOpeningEventArgs` represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScriptKind {
    Alert,
    Confirm,
    Prompt,
}

/// Held WebView2 deferral + event args for one pending dialog.
pub(crate) enum Handler {
    Script {
        kind: ScriptKind,
        default: String,
        args: ICoreWebView2ScriptDialogOpeningEventArgs,
        deferral: ICoreWebView2Deferral,
    },
    BasicAuth {
        args: ICoreWebView2BasicAuthenticationRequestedEventArgs,
        deferral: ICoreWebView2Deferral,
    },
    Cert {
        args: ICoreWebView2ServerCertificateErrorDetectedEventArgs,
        deferral: ICoreWebView2Deferral,
    },
    Download {
        args: ICoreWebView2DownloadStartingEventArgs,
        deferral: ICoreWebView2Deferral,
        on_accept: Box<dyn FnOnce() -> Option<PathBuf>>,
        on_cancel: Box<dyn FnOnce()>,
    },
    /// A page's camera or microphone request (#80): **Allow** (`Accept`) allows it; anything
    /// else, or a drop, denies it.
    Permission {
        args: ICoreWebView2PermissionRequestedEventArgs,
        deferral: ICoreWebView2Deferral,
    },
    #[cfg(test)]
    Fake(Box<dyn FnOnce(&DialogAnswer)>),
}

/// Completes a held WebView2 deferral exactly once: via [`Once::answer`] or with
/// `DialogAnswer::Cancel` on drop (inside `wv::guard`).
pub(crate) struct Once(Option<Handler>);

impl Once {
    pub(crate) fn new(handler: Handler) -> Once {
        Once(Some(handler))
    }

    /// Applies `answer` and completes the underlying WebView2 deferral. Returns `true` if this
    /// call actually answered the handler (`false` if already answered).
    pub(crate) fn answer(&mut self, answer: &DialogAnswer) -> bool {
        let Some(handler) = self.0.take() else {
            return false;
        };
        match handler {
            Handler::Script {
                kind,
                default,
                args,
                deferral,
            } => {
                match kind {
                    ScriptKind::Alert => {
                        // SAFETY: live `ICoreWebView2ScriptDialogOpeningEventArgs` held by deferral.
                        let _ok = unsafe { args.Accept() };
                    }
                    ScriptKind::Confirm => {
                        if matches!(answer, DialogAnswer::Accept | DialogAnswer::Text(_)) {
                            // SAFETY: accepts `confirm()` on live args held by deferral.
                            let _ok = unsafe { args.Accept() };
                        }
                    }
                    ScriptKind::Prompt => match answer {
                        DialogAnswer::Accept => {
                            let wide = HSTRING::from(default);
                            // SAFETY: sets default prompt response on live args held by deferral.
                            let _r = unsafe { args.SetResultText(PCWSTR::from_raw(wide.as_ptr())) };
                            // SAFETY: accepts `prompt()` on live args held by deferral.
                            let _a = unsafe { args.Accept() };
                        }
                        DialogAnswer::Text(text) => {
                            let wide = HSTRING::from(text);
                            // SAFETY: sets user-typed prompt response on live args held by deferral.
                            let _r = unsafe { args.SetResultText(PCWSTR::from_raw(wide.as_ptr())) };
                            // SAFETY: accepts `prompt()` on live args held by deferral.
                            let _a = unsafe { args.Accept() };
                        }
                        DialogAnswer::Cancel | DialogAnswer::Credentials { .. } => {}
                    },
                }
                // SAFETY: completes the deferral once so WebView2 resumes script execution.
                let _done = unsafe { deferral.Complete() };
            }
            Handler::BasicAuth { args, deferral } => {
                match answer {
                    DialogAnswer::Credentials { user, password } => {
                        // SAFETY: queries mutable response object on live auth args.
                        if let Ok(resp) = unsafe { args.Response() } {
                            let u = HSTRING::from(user);
                            let p = HSTRING::from(password.expose());
                            // SAFETY: writes username into live `ICoreWebView2BasicAuthenticationResponse`.
                            let _u = unsafe { resp.SetUserName(PCWSTR::from_raw(u.as_ptr())) };
                            // SAFETY: writes password into live `ICoreWebView2BasicAuthenticationResponse`.
                            let _p = unsafe { resp.SetPassword(PCWSTR::from_raw(p.as_ptr())) };
                        } else {
                            // SAFETY: cancels auth if response object could not be obtained.
                            let _c = unsafe { args.SetCancel(true) };
                        }
                    }
                    _ => {
                        // SAFETY: cancels HTTP Basic auth so the server's 401 page loads.
                        let _c = unsafe { args.SetCancel(true) };
                    }
                }
                // SAFETY: completes the deferral once.
                let _done = unsafe { deferral.Complete() };
            }
            Handler::Cert { args, deferral } => {
                let action = match answer {
                    DialogAnswer::Accept => {
                        COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_ALWAYS_ALLOW
                    }
                    _ => COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL,
                };
                // SAFETY: sets certificate decision on live args held by deferral.
                let _set = unsafe { args.SetAction(action) };
                // SAFETY: completes the deferral once.
                let _done = unsafe { deferral.Complete() };
            }
            Handler::Download {
                args,
                deferral,
                on_accept,
                on_cancel,
            } => {
                match answer {
                    DialogAnswer::Accept => {
                        if let Some(dest) = on_accept() {
                            let wide = HSTRING::from(dest.as_os_str());
                            // SAFETY: writes destination path on live download args held by deferral.
                            let _p =
                                unsafe { args.SetResultFilePath(PCWSTR::from_raw(wide.as_ptr())) };
                            // SAFETY: allows the download to proceed after user confirmation.
                            let _c = unsafe { args.SetCancel(false) };
                        } else {
                            // SAFETY: cancels the download when destination placement failed.
                            let _c = unsafe { args.SetCancel(true) };
                        }
                    }
                    _ => {
                        on_cancel();
                        // SAFETY: cancels the unconfirmed download on live args held by deferral.
                        let _c = unsafe { args.SetCancel(true) };
                    }
                }
                // SAFETY: completes the deferral once so WebView2 proceeds or cancels cleanly.
                let _done = unsafe { deferral.Complete() };
            }
            Handler::Permission { args, deferral } => {
                let state = match answer {
                    DialogAnswer::Accept => COREWEBVIEW2_PERMISSION_STATE_ALLOW,
                    _ => COREWEBVIEW2_PERMISSION_STATE_DENY,
                };
                // SAFETY: sets the permission decision on live args held by the deferral.
                let _set = unsafe { args.SetState(state) };
                // SAFETY: completes the deferral once so the page's `getUserMedia` settles.
                let _done = unsafe { deferral.Complete() };
            }
            #[cfg(test)]
            Handler::Fake(f) => f(answer),
        }
        true
    }
}

impl Drop for Once {
    fn drop(&mut self) {
        wv::guard(|| {
            self.answer(&DialogAnswer::Cancel);
        });
    }
}

struct Entry {
    surface: SurfaceId,
    handlers: Vec<Once>,
    /// For a certificate dialog: `(host:port key, Option<(private, registrable_site)>)`.
    cert: Option<(String, Option<(bool, String)>)>,
    /// For a download confirmation dialog: `(private, site)` remembered on Accept for this run.
    download: Option<(bool, String)>,
}

/// Holds all pending dialog deferrals for one `WvEngine`, keyed by `DialogId`.
#[derive(Default)]
pub(crate) struct Desk {
    last_id: Cell<u64>,
    held: RefCell<BTreeMap<DialogId, Entry>>,
    /// Run-scoped certificate bypasses ("Visit anyway"), partitioned by `(private, site)`.
    bypass: RefCell<BTreeSet<(bool, String)>>,
    /// Run-scoped download site allows ("Download"), partitioned by `(private, site)` (R4).
    download_allows: RefCell<BTreeSet<(bool, String)>>,
    answered: Cell<u64>,
}

impl Desk {
    /// Holds `once` under a new `DialogId` for `surface`.
    /// Returns `None` if coalesced into an existing cert dialog for the same `(surface, host:port)`
    /// or if `surface` already holds `MAX_PER_VIEW` dialogs (in which case `once` is cancelled now).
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

    /// Holds an unconfirmed download's deferral behind a `DialogKind::Download` question on
    /// `surface`. Accepting lets `(private, site)` download without asking again for this run.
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

    /// Whether `site` was allowed to download this run for tabs of privacy `private` (R4).
    pub(crate) fn download_allowed(&self, private: bool, site: &str) -> bool {
        !site.is_empty()
            && self
                .download_allows
                .try_borrow()
                .is_ok_and(|a| a.contains(&(private, site.to_owned())))
    }

    /// Cancels `once` immediately without assigning an id.
    pub(crate) fn cancel(&self, once: Once) {
        self.settle(vec![once], &DialogAnswer::Cancel);
    }

    /// Returns the owning `SurfaceId` if `id` is a held HTTP Basic Auth dialog.
    pub(crate) fn basic_auth_surface(&self, id: DialogId) -> Option<SurfaceId> {
        let held = self.held.try_borrow().ok()?;
        let entry = held.get(&id)?;
        entry
            .handlers
            .iter()
            .any(|o| matches!(o.0, Some(Handler::BasicAuth { .. })))
            .then_some(entry.surface)
    }

    /// The view whose page waits on `id` for the camera or the microphone.
    pub(crate) fn permission_surface(&self, id: DialogId) -> Option<SurfaceId> {
        let held = self.held.try_borrow().ok()?;
        let entry = held.get(&id)?;
        entry
            .handlers
            .iter()
            .any(|o| matches!(o.0, Some(Handler::Permission { .. })))
            .then_some(entry.surface)
    }

    /// Answers dialog `id` (`Effect::AnswerDialog`). Unknown/already-answered ids are no-ops.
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
            && !site.1.is_empty()
            && let Ok(mut allows) = self.download_allows.try_borrow_mut()
        {
            allows.insert(site.clone());
        }
        self.settle(entry.handlers, answer);
    }

    /// Cancels every waiting dialog belonging to `surface`.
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

    /// Whether `site` was allowed ("Visit anyway") this run for tabs of privacy `private`.
    pub(crate) fn bypassed(&self, private: bool, site: &str) -> bool {
        self.bypass
            .try_borrow()
            .is_ok_and(|b| b.contains(&(private, site.to_owned())))
    }

    fn settle(&self, handlers: Vec<Once>, answer: &DialogAnswer) {
        for mut once in handlers {
            if once.answer(answer) {
                self.answered.set(self.answered.get().saturating_add(1));
            }
        }
    }

    #[cfg(test)]
    fn ids(&self) -> Vec<DialogId> {
        self.held
            .try_borrow()
            .map(|h| h.keys().copied().collect())
            .unwrap_or_default()
    }

    #[cfg(test)]
    fn answered_count(&self) -> u64 {
        self.answered.get()
    }
}

/// Normalizes a requesting frame/server URI into a dialog origin `SiteUrl`, returning `None` for
/// opaque/sandboxed/non-origin URIs (`about:srcdoc`, `about:blank`, `data:`, `blob:`, `null`) so
/// an opaque iframe can never borrow the top page's name.
pub(crate) fn dialog_origin(raw_uri: &str) -> Option<SiteUrl> {
    let url = nav::safe_url(raw_uri)?;
    let s = url.as_str();
    let lower_scheme = nav::scheme_of(s)?;
    match lower_scheme.as_str() {
        "http" | "https" => {
            let host = url.host_str()?;
            if host.is_empty() {
                return None;
            }
            let origin_text = origin_only(s)?;
            SiteUrl::parse(&origin_text).ok()
        }
        "file" => Some(url),
        _ => None,
    }
}

/// Extracts `scheme://authority/` from an already credential-stripped `http(s)` URL.
fn origin_only(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{authority}/"))
}

/// Extracts `host:port` (defaulting `https` to `443`, `http` to `80`) for certificate coalescing.
pub(crate) fn host_port_key(url: &SiteUrl) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let s = url.as_str();
    let (scheme, rest) = s.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let port = if let Some(after_bracket) = authority.strip_prefix('[') {
        after_bracket
            .split_once("]:")
            .and_then(|(_, p)| p.parse::<u16>().ok())
    } else {
        authority
            .rsplit_once(':')
            .and_then(|(_, p)| p.parse::<u16>().ok())
    };
    let port = port.unwrap_or(if scheme.eq_ignore_ascii_case("http") {
        80
    } else {
        443
    });
    Some(format!("{host}:{port}"))
}

/// Registrable domain for certificate bypass keyed by `host`.
pub(crate) fn site_of_host(host: &str) -> Option<String> {
    let url = SiteUrl::parse(&format!("https://{host}/")).ok()?;
    popups::site_of(&url)
}

/// Returns `true` when a certificate error for `request_url` matches the host of the view's
/// current or in-flight main-frame navigation (prevents subresource cert errors on third-party
/// hosts from showing "Visit anyway").
pub(crate) fn matches_main_frame_host(request_url: &SiteUrl, active_url: Option<&SiteUrl>) -> bool {
    let Some(req_host) = request_url.host_str() else {
        return false;
    };
    let Some(active_host) = active_url.and_then(SiteUrl::host_str) else {
        return false;
    };
    req_host.eq_ignore_ascii_case(active_host)
}

/// Parses `realm="..."` (or unquoted `realm=token`) out of an HTTP `WWW-Authenticate` challenge
/// string (e.g. `Basic realm="Admin Area", charset="UTF-8"`).
pub(crate) fn extract_realm(challenge: &str) -> String {
    let lower = challenge.to_ascii_lowercase();
    let Some(pos) = lower.find("realm=") else {
        return String::new();
    };
    let rest = challenge.get(pos + 6..).unwrap_or("").trim_start();
    if let Some(after_quote) = rest.strip_prefix('"') {
        let mut out = String::new();
        let mut escaped = false;
        for ch in after_quote.chars() {
            if escaped {
                out.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                break;
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        rest.split([',', ' ', '\t']).next().unwrap_or("").to_owned()
    }
}

/// Fixed user-facing summary for a WebView2 certificate error (never raw certificate text).
pub(crate) fn cert_summary(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> String {
    let detail = match status {
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED => {
            "Its certificate has expired or is not valid yet."
        }
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT => {
            "Its certificate is for a different site."
        }
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED => "Its certificate has been revoked.",
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID => {
            "Its certificate is not signed by an authority Windows trusts."
        }
        _ => "Its certificate is not valid.",
    };
    format!("This connection is not private. {detail}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    fn fake_once() -> (Once, Rc<RefCell<Vec<DialogAnswer>>>) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let log_cb = Rc::clone(&log);
        let once = Once::new(Handler::Fake(Box::new(move |ans| {
            log_cb.borrow_mut().push(ans.clone());
        })));
        (once, log)
    }

    #[test]
    fn once_answers_exactly_once_and_cancels_on_drop() {
        let (mut a, log_a) = fake_once();
        assert!(a.answer(&DialogAnswer::Accept));
        assert!(!a.answer(&DialogAnswer::Cancel));
        drop(a);
        assert_eq!(log_a.borrow().as_slice(), &[DialogAnswer::Accept]);

        let (b, log_b) = fake_once();
        drop(b);
        assert_eq!(log_b.borrow().as_slice(), &[DialogAnswer::Cancel]);
    }

    #[test]
    fn desk_caps_per_view_coalesces_certs_and_partitions_bypass_by_privacy() {
        let desk = Desk::default();
        let mut logs = Vec::new();
        for _ in 0..MAX_PER_VIEW + 3 {
            let (once, log) = fake_once();
            logs.push(log);
            desk.hold(SurfaceId(1), once, None);
        }
        assert_eq!(desk.ids().len(), MAX_PER_VIEW);
        assert_eq!(
            logs.iter().filter(|l| l.borrow().len() == 1).count(),
            3,
            "excess dialogs cancelled immediately"
        );
        desk.answer_all_of(SurfaceId(1));
        assert!(desk.ids().is_empty());
        assert!(logs.iter().all(|l| l.borrow().len() == 1));
        assert_eq!(
            desk.answered_count(),
            u64::try_from(MAX_PER_VIEW + 3).unwrap_or(0)
        );

        // Certificate coalescing & privacy partition.
        let key = || {
            Some((
                "bad.example:443".to_owned(),
                Some((false, "bad.example".to_owned())),
            ))
        };
        let (c1, l1) = fake_once();
        let (c2, l2) = fake_once();
        let id = desk.hold(SurfaceId(2), c1, key()).unwrap();
        assert_eq!(desk.hold(SurfaceId(2), c2, key()), None);
        assert!(!desk.bypassed(false, "bad.example"));

        desk.answer(id, &DialogAnswer::Accept);
        assert_eq!(l1.borrow().as_slice(), &[DialogAnswer::Accept]);
        assert_eq!(l2.borrow().as_slice(), &[DialogAnswer::Accept]);
        assert!(desk.bypassed(false, "bad.example"));
        assert!(!desk.bypassed(true, "bad.example"));

        // Download site allow-list is partitioned by privacy (R4) and ignores Cancel.
        let (d1, dl1) = fake_once();
        let did1 = desk
            .hold_download(SurfaceId(3), d1, (false, "files.example".to_owned()))
            .unwrap();
        desk.answer(did1, &DialogAnswer::Cancel);
        assert_eq!(dl1.borrow().as_slice(), &[DialogAnswer::Cancel]);
        assert!(!desk.download_allowed(false, "files.example"));

        let (d2, dl2) = fake_once();
        let did2 = desk
            .hold_download(SurfaceId(3), d2, (false, "files.example".to_owned()))
            .unwrap();
        desk.answer(did2, &DialogAnswer::Accept);
        assert_eq!(dl2.borrow().as_slice(), &[DialogAnswer::Accept]);
        assert!(desk.download_allowed(false, "files.example"));
        assert!(!desk.download_allowed(true, "files.example"));
        assert!(!desk.download_allowed(false, ""));
    }

    #[test]
    fn dialog_origin_normalizes_web_urls_and_rejects_opaque_frames() {
        assert_eq!(
            dialog_origin("https://alice:pw@example.com:8443/path?x=1")
                .map(|u| u.as_str().to_owned()),
            Some("https://example.com:8443/".to_owned())
        );
        assert_eq!(dialog_origin("about:srcdoc"), None);
        assert_eq!(dialog_origin("about:blank"), None);
        assert_eq!(dialog_origin("data:text/html,hi"), None);
        assert_eq!(dialog_origin("javascript:alert(1)"), None);
        assert!(dialog_origin("file:///C:/test.html").is_some());
    }

    #[test]
    fn extract_realm_handles_quoted_escaped_and_missing_realms() {
        assert_eq!(extract_realm(r#"Basic realm="Admin Area""#), "Admin Area");
        assert_eq!(
            extract_realm(r#"Digest REALM="Say \"Hi\"", qop="auth""#),
            r#"Say "Hi""#
        );
        assert_eq!(extract_realm("Basic realm=Simple"), "Simple");
        assert_eq!(extract_realm("Basic"), "");
    }

    #[test]
    fn host_port_and_main_frame_host_matching_work() {
        let a = SiteUrl::parse("https://Example.COM:8443/login").unwrap();
        let b = SiteUrl::parse("https://example.com/home").unwrap();
        let c = SiteUrl::parse("https://other.example/ad.js").unwrap();
        assert_eq!(host_port_key(&a).as_deref(), Some("example.com:8443"));
        assert_eq!(host_port_key(&b).as_deref(), Some("example.com:443"));
        assert!(matches_main_frame_host(&a, Some(&b)));
        assert!(!matches_main_frame_host(&c, Some(&b)));
        assert!(!matches_main_frame_host(&c, None));
        assert_eq!(
            site_of_host("sub.bad.example").as_deref(),
            Some("bad.example")
        );
        assert!(
            cert_summary(COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED).contains("expired")
        );
    }
}
