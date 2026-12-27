//! Navigation tracking, WebView2 error-to-`LoadFailure` classification, URL credential stripping,
//! and process-failure classification (P7 W2-A).
//!
//! Pure logic with zero `unsafe`, mirroring `emblem-web-wk::delegates`'s `Loads`, `classify`, and
//! `load_failure` contracts.

use emblem_domain::LoadFailure;
use emblem_primitives::SiteUrl;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE, COREWEBVIEW2_WEB_ERROR_STATUS,
    COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS,
    COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET, COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED,
    COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE,
    COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED,
    COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED,
    COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED,
    COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE, COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT,
    COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR, COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN,
    COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED,
    COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED,
};

/// Maximum URL length accepted from WebView2 (matches `emblem-web-wk::text::MAX_COMMITTED_URL_UNITS`).
const MAX_URL_BYTES: usize = 2 * 1024 * 1024;

/// How a main-frame navigation's scheme is classified (matches `emblem-web-wk::delegates::Scheme`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    /// Allowed inside WebView2 (`http`, `https`, `about`, `data`, `blob`, `file`, `javascript`).
    Web,
    /// `emblem:` — internal pages are drawn by GPUI, never WebView2.
    Ours,
    /// Another application's scheme (`mailto:`, `tel:`, custom protocol).
    Other,
}

/// Classifies a lowercase URL scheme string (or full URL's scheme).
pub(crate) fn classify_scheme(scheme: &str) -> Scheme {
    match scheme {
        "" | "http" | "https" | "about" | "data" | "blob" | "file" | "javascript" => Scheme::Web,
        "emblem" => Scheme::Ours,
        _ => Scheme::Other,
    }
}

/// Extracts the lower-cased scheme prefix before `:` from `raw`, if any.
pub(crate) fn scheme_of(raw: &str) -> Option<String> {
    let (scheme, _) = raw.split_once(':')?;
    if scheme.is_empty()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

/// Maps a WebView2 `COREWEBVIEW2_WEB_ERROR_STATUS` and optional `HttpStatusCode` (from
/// `ICoreWebView2NavigationCompletedEventArgs2`) on a failed main-frame `NavigationCompleted`
/// (`IsSuccess == false`) to the domain's closed [`LoadFailure`] enum (`None` for HTTP responses,
/// cancels, certificate errors which have their own dialog, and authentication prompts — matching
/// `emblem-web-wk::delegates::load_failure`).
///
/// Note:
/// - WebView2 sets `IsSuccess == false` and `WebErrorStatus == UNKNOWN (0)` alongside
///   `HttpStatusCode >= 400` whenever a server answers with an HTTP 4xx/5xx error page. Because an
///   HTTP status means the network connection succeeded and the server returned a document (unlike
///   a provisional transport failure), any `http_status >= 100` maps to `None` (matching WebKit).
/// - When `http_status == 0` (no HTTP response received), WebView2 reports
///   `COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN` (`0`) for Chromium transport errors outside the other
///   17 enum buckets — notably `net::ERR_CONNECTION_REFUSED` on loopback/refused ports — so
///   `UNKNOWN` with `http_status == 0` maps to `Other`.
/// - `COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED` (`9`) is what WebView2 reports for
///   `net::ERR_ABORTED` when Chromium aborts a navigation that converted into a download, so it
///   maps to `None` alongside `OPERATION_CANCELED`.
pub(crate) fn load_failure(
    status: COREWEBVIEW2_WEB_ERROR_STATUS,
    http_status: i32,
) -> Option<LoadFailure> {
    if http_status >= 100 {
        return None;
    }
    match status {
        COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS
        | COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED
        | COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED => None,
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => Some(LoadFailure::NotFound),
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
        | COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE => Some(LoadFailure::Refused),
        COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT => Some(LoadFailure::TimedOut),
        COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED => Some(LoadFailure::Offline),
        COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN
        | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
        | COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE
        | COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED
        | COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR => Some(LoadFailure::Other),
        _ => Some(LoadFailure::Other),
    }
}

/// Whether a transport failure (`http_status < 100`) on a sleeping tab's initial wake navigation
/// is a transient socket/network-change drop (`ERR_NETWORK_CHANGED`, `ERR_CONNECTION_RESET`,
/// `ERR_EMPTY_RESPONSE`) eligible for a single automatic retry.
pub(crate) fn is_transient_wake_error(
    status: COREWEBVIEW2_WEB_ERROR_STATUS,
    http_status: i32,
) -> bool {
    http_status < 100
        && matches!(
            status,
            COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED
                | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
                | COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE
        )
}

/// Parses `raw` into a [`SiteUrl`] with any `user:pass@` credentials stripped (matches macOS
/// `failing_url`), refusing URLs over `MAX_URL_BYTES`.
pub(crate) fn safe_url(raw: &str) -> Option<SiteUrl> {
    if raw.len() > MAX_URL_BYTES {
        return None;
    }
    let parsed = SiteUrl::parse(raw).ok()?;
    SiteUrl::parse(&parsed.display_without_credentials()).ok()
}

/// How a `ProcessFailed` event should be handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CrashAction {
    /// The shared WebView2 browser process died: every live view crashed and the environment must
    /// be recreated once.
    BrowserProcessExited,
    /// This view's renderer process crashed or hung: emit `WebEvent::ContentCrashed { tab }`.
    RendererCrashed,
    /// GPU / utility / sandbox / plugin helper process: WebView2 recovers it transparently; log
    /// only, never tear down the tab.
    AuxiliaryProcess,
}

/// Classifies a WebView2 `COREWEBVIEW2_PROCESS_FAILED_KIND`.
pub(crate) fn classify_crash(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> CrashAction {
    match kind {
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
            CrashAction::BrowserProcessExited
        }
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
        | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE
        | COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED => {
            CrashAction::RendererCrashed
        }
        _ => CrashAction::AuxiliaryProcess,
    }
}

/// Decision produced by [`NavTracker::on_completed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NavCompletion {
    /// If present, emit `WebEvent::LoadFailed { tab, url, why }` before `LoadFinished`.
    pub(crate) failed: Option<(Option<SiteUrl>, LoadFailure)>,
    /// Emit `WebEvent::LoadFinished { tab }`.
    pub(crate) finished: bool,
    /// When set, the caller should re-issue `Navigate(url)` once instead of failing the load
    /// (transient disconnect/reset on a sleeping tab's initial restore navigation).
    pub(crate) retry_url: Option<SiteUrl>,
}

/// Per-view navigation state matching the `tab.wait` contract ("every load ends once"):
/// - superseded older navigations do not emit stale `LoadFailed` / `LoadFinished`;
/// - a crash ends any in-flight navigation so later completion callbacks emit nothing;
/// - the failing URL from `NavigationStarting` is remembered for `WebEvent::LoadFailed`;
/// - a sleeping tab's initial restore navigation may retry once on a transient socket/network drop.
#[derive(Debug, Default)]
pub(crate) struct NavTracker {
    current_id: Option<u64>,
    pending_url: Option<SiteUrl>,
    crashed: bool,
    /// Set when `BasicAuthenticationRequested` is answered with credentials so the intermediate
    /// `NavigationCompleted(VALID_AUTHENTICATION_CREDENTIALS_REQUIRED)` of the challenged request
    /// does not emit a premature `LoadFinished` before Chromium's credential retry starts.
    auth_retrying: bool,
    /// One-shot retry budget armed only for `Effect::RestoreView` (spent on first completion).
    restore_retry_budget: bool,
}

impl NavTracker {
    /// Arms a single automatic retry for the initial navigation of a waking sleeping tab
    /// (`Effect::RestoreView`). Disarmed on the first completion or crash so it can never loop.
    pub(crate) fn arm_restore_retry(&mut self) {
        self.restore_retry_budget = true;
    }

    /// Records a main-frame navigation starting (`NavigationStarting`).
    pub(crate) fn on_starting(&mut self, nav_id: u64, url: Option<SiteUrl>) {
        self.current_id = Some(nav_id);
        self.pending_url = url;
        self.crashed = false;
        self.auth_retrying = false;
    }

    /// Marks that HTTP Basic Auth credentials were submitted for the in-flight navigation and
    /// Chromium will follow with a retry navigation.
    pub(crate) fn on_auth_retrying(&mut self) {
        self.auth_retrying = true;
    }

    /// Marks the view's content process as crashed. Returns `true` the first time (preventing
    /// duplicate `ContentCrashed` emissions from cascading frame failures).
    pub(crate) fn on_crashed(&mut self) -> bool {
        if self.crashed {
            return false;
        }
        self.crashed = true;
        self.current_id = None;
        self.pending_url = None;
        self.auth_retrying = false;
        self.restore_retry_budget = false;
        true
    }

    /// Whether the view is currently crashed (suppresses stale title/navigation events).
    pub(crate) fn is_crashed(&self) -> bool {
        self.crashed
    }

    /// Is a navigation under way, whose `NavigationCompleted` is still to come?
    pub(crate) fn in_flight(&self) -> bool {
        self.current_id.is_some()
    }

    /// URL of the currently in-flight navigation, if any (fallback for sleeping before commit).
    pub(crate) fn pending_url(&self) -> Option<SiteUrl> {
        self.pending_url.clone()
    }

    /// Evaluates a `NavigationCompleted` callback for `nav_id`.
    pub(crate) fn on_completed(
        &mut self,
        nav_id: Option<u64>,
        is_success: bool,
        status: COREWEBVIEW2_WEB_ERROR_STATUS,
        http_status: i32,
        fallback_url: Option<SiteUrl>,
    ) -> NavCompletion {
        if self.crashed {
            return NavCompletion {
                failed: None,
                finished: false,
                retry_url: None,
            };
        }
        // Ignore a superseded older navigation if a newer one already started.
        if let (Some(current), Some(got)) = (self.current_id, nav_id)
            && got != current
        {
            return NavCompletion {
                failed: None,
                finished: false,
                retry_url: None,
            };
        }
        // When Basic Auth credentials were submitted, WebView2 may fire `NavigationCompleted` for
        // the challenged 401 request *before* `NavigationStarting` for the authenticated retry.
        // Swallow that intermediate completion so `tab.wait` waits for the real retried page.
        if !is_success
            && self.auth_retrying
            && matches!(
                status,
                COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED
                    | COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED
            )
        {
            self.auth_retrying = false;
            return NavCompletion {
                failed: None,
                finished: false,
                retry_url: None,
            };
        }
        self.auth_retrying = false;
        let target_url = self.pending_url.take().or(fallback_url);
        self.current_id = None;
        let can_retry = std::mem::replace(&mut self.restore_retry_budget, false);
        if !is_success
            && can_retry
            && is_transient_wake_error(status, http_status)
            && let Some(url) = target_url
        {
            return NavCompletion {
                failed: None,
                finished: false,
                retry_url: Some(url),
            };
        }
        let failed = if is_success {
            None
        } else {
            load_failure(status, http_status).map(|why| (target_url, why))
        };
        NavCompletion {
            failed,
            finished: true,
            retry_url: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED,
    };

    #[test]
    fn every_web_error_status_maps_to_expected_load_failure() {
        use LoadFailure as F;
        let cases: &[(COREWEBVIEW2_WEB_ERROR_STATUS, Option<LoadFailure>)] = &[
            (COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN, Some(F::Other)),
            (COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, None),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT,
                None,
            ),
            (COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED, None),
            (COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID, None),
            (COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED, None),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS,
                None,
            ),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED,
                None,
            ),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED,
                None,
            ),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED,
                Some(F::NotFound),
            ),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT,
                Some(F::Refused),
            ),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE,
                Some(F::Refused),
            ),
            (COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT, Some(F::TimedOut)),
            (COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED, Some(F::Offline)),
            (COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED, None),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET,
                Some(F::Other),
            ),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE,
                Some(F::Other),
            ),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED,
                Some(F::Other),
            ),
            (
                COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR,
                Some(F::Other),
            ),
            (COREWEBVIEW2_WEB_ERROR_STATUS(9999), Some(F::Other)),
        ];
        for &(status, want) in cases {
            assert_eq!(load_failure(status, 0), want, "status={status:?}");
        }
    }

    #[test]
    fn http_error_responses_do_not_emit_load_failure() {
        for http_status in [400, 401, 403, 404, 429, 500, 502, 503] {
            assert_eq!(
                load_failure(COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN, http_status),
                None,
                "HTTP {http_status} is a server response, not a transport failure"
            );
            assert_eq!(
                load_failure(COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR, http_status),
                None,
                "HTTP {http_status}"
            );
        }
    }

    #[test]
    fn restore_retry_fires_at_most_once_for_transient_wake_errors() {
        let url = safe_url("https://wake.example/page").unwrap();

        // Armed for sleeping-tab wake: first DISCONNECTED triggers a single retry with no notice.
        let mut tracker = NavTracker::default();
        tracker.arm_restore_retry();
        tracker.on_starting(1, Some(url.clone()));
        assert_eq!(
            tracker.on_completed(
                Some(1),
                false,
                COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED,
                0,
                None,
            ),
            NavCompletion {
                failed: None,
                finished: false,
                retry_url: Some(url.clone()),
            }
        );

        // Second failure (still offline) must NOT loop: emits LoadFailed(Offline) + LoadFinished.
        tracker.on_starting(2, Some(url.clone()));
        assert_eq!(
            tracker.on_completed(
                Some(2),
                false,
                COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED,
                0,
                None,
            ),
            NavCompletion {
                failed: Some((Some(url.clone()), LoadFailure::Offline)),
                finished: true,
                retry_url: None,
            }
        );

        // Non-transient DNS failure never retries even when armed.
        let mut dns = NavTracker::default();
        dns.arm_restore_retry();
        dns.on_starting(10, Some(url.clone()));
        assert_eq!(
            dns.on_completed(
                Some(10),
                false,
                COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED,
                0,
                None,
            ),
            NavCompletion {
                failed: Some((Some(url.clone()), LoadFailure::NotFound)),
                finished: true,
                retry_url: None,
            }
        );

        // A successful initial wake disarms the retry budget for later navigations.
        let mut ok_then_fail = NavTracker::default();
        ok_then_fail.arm_restore_retry();
        ok_then_fail.on_starting(20, Some(url.clone()));
        assert_eq!(
            ok_then_fail.on_completed(
                Some(20),
                true,
                COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN,
                200,
                None,
            ),
            NavCompletion {
                failed: None,
                finished: true,
                retry_url: None,
            }
        );
        ok_then_fail.on_starting(21, Some(url.clone()));
        assert_eq!(
            ok_then_fail.on_completed(
                Some(21),
                false,
                COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET,
                0,
                None,
            ),
            NavCompletion {
                failed: Some((Some(url), LoadFailure::Other)),
                finished: true,
                retry_url: None,
            }
        );
    }

    #[test]
    fn nav_tracker_ignores_superseded_and_post_crash_completions() {
        let mut tracker = NavTracker::default();
        let first = safe_url("https://first.example/").unwrap();
        let second = safe_url("https://second.example/").unwrap();

        tracker.on_starting(1, Some(first));
        tracker.on_starting(2, Some(second.clone()));

        // Superseded navigation 1 fails with OPERATION_CANCELED -> must emit nothing.
        let stale = tracker.on_completed(
            Some(1),
            false,
            COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED,
            0,
            None,
        );
        assert_eq!(
            stale,
            NavCompletion {
                failed: None,
                finished: false,
                retry_url: None,
            }
        );

        // Active navigation 2 fails with DNS error -> emits LoadFailed(second, NotFound) + LoadFinished.
        let done = tracker.on_completed(
            Some(2),
            false,
            COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED,
            0,
            None,
        );
        assert_eq!(
            done,
            NavCompletion {
                failed: Some((Some(second), LoadFailure::NotFound)),
                finished: true,
                retry_url: None,
            }
        );

        // Download conversion (`net::ERR_ABORTED` -> CONNECTION_ABORTED) suppresses bogus LoadFailed.
        let dl = safe_url("https://dl.example/report.bin").unwrap();
        tracker.on_starting(20, Some(dl.clone()));
        assert_eq!(
            tracker.on_completed(
                Some(20),
                false,
                COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
                0,
                Some(dl),
            ),
            NavCompletion {
                failed: None,
                finished: true,
                retry_url: None,
            }
        );

        // Crash ends in-flight navigation and deduplicates repeated crashes.
        tracker.on_starting(3, safe_url("https://third.example/"));
        assert!(tracker.on_crashed());
        assert!(!tracker.on_crashed());
        assert!(tracker.is_crashed());
        let after_crash = tracker.on_completed(
            Some(3),
            false,
            COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR,
            0,
            None,
        );
        assert_eq!(
            after_crash,
            NavCompletion {
                failed: None,
                finished: false,
                retry_url: None,
            }
        );
    }

    #[test]
    fn nav_tracker_suppresses_intermediate_basic_auth_completion_only_when_retrying() {
        let mut tracker = NavTracker::default();
        let auth_url = safe_url("https://auth.example/secret").unwrap();

        // Case 1: credentials submitted -> intermediate 401 completion arriving before retry
        // NavigationStarting emits nothing; retry completion emits LoadFinished once.
        tracker.on_starting(2, Some(auth_url.clone()));
        tracker.on_auth_retrying();
        let intermediate = tracker.on_completed(
            Some(2),
            false,
            COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED,
            401,
            Some(auth_url.clone()),
        );
        assert_eq!(
            intermediate,
            NavCompletion {
                failed: None,
                finished: false,
                retry_url: None,
            }
        );
        tracker.on_starting(3, Some(auth_url.clone()));
        let retried = tracker.on_completed(
            Some(3),
            true,
            COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN,
            200,
            Some(auth_url.clone()),
        );
        assert_eq!(
            retried,
            NavCompletion {
                failed: None,
                finished: true,
                retry_url: None,
            }
        );

        // Case 2: BasicAuth cancelled (not retrying) -> completion still finishes the load.
        tracker.on_starting(4, Some(auth_url.clone()));
        let cancelled = tracker.on_completed(
            Some(4),
            false,
            COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED,
            401,
            Some(auth_url),
        );
        assert_eq!(
            cancelled,
            NavCompletion {
                failed: None,
                finished: true,
                retry_url: None,
            }
        );
    }

    #[test]
    fn safe_url_strips_credentials_and_classifies_schemes() {
        let cleaned = safe_url("https://alice:hunter2@example.com/secret").unwrap();
        assert!(!cleaned.as_str().contains("hunter2"));
        assert!(!cleaned.as_str().contains("alice"));
        assert_eq!(cleaned.as_str(), "https://example.com/secret");

        assert_eq!(scheme_of("EMBLEM://settings").as_deref(), Some("emblem"));
        assert_eq!(classify_scheme("emblem"), Scheme::Ours);
        assert_eq!(classify_scheme("https"), Scheme::Web);
        assert_eq!(classify_scheme("mailto"), Scheme::Other);
    }

    #[test]
    fn crash_classifier_separates_browser_renderer_and_auxiliary() {
        assert_eq!(
            classify_crash(COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED),
            CrashAction::BrowserProcessExited
        );
        assert_eq!(
            classify_crash(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED),
            CrashAction::RendererCrashed
        );
        assert_eq!(
            classify_crash(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE),
            CrashAction::RendererCrashed
        );
        assert_eq!(
            classify_crash(COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED),
            CrashAction::RendererCrashed
        );
        assert_eq!(
            classify_crash(COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED),
            CrashAction::AuxiliaryProcess
        );
        assert_eq!(
            classify_crash(COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED),
            CrashAction::AuxiliaryProcess
        );
    }
}
