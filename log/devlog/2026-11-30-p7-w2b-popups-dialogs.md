# 2026-11-30: P7 S2 / W2-B — WebView2 pop-ups, held dialogs, Basic Auth, certificates, permissions, and external schemes

Branch `win/w2b-popups-dialogs` (branched from `win/w2a-lifecycle-crash-loadfailed` `ffb7a61`). Tracking issues: #42 (step **S2**), #22 (**W2**, piece 2 of 3).

Machine: Windows 11 Home 26300, `x86_64` (`AMD64`), WebView2 runtime `158.0.4370.45`, Windows SDK `10.0.26100.0`, Visual Studio 2022 Community MSVC `14.44.35207`, `rustc 1.99.0`, `cargo-deny 0.20.2`.

## What landed

- **`crates/emblem-web-wv2/src/gesture.rs`** (pure, zero `unsafe`, 3 unit tests):
  - `Ledger` tracking trusted gestures (`Effect::GestureForTest` within `popups::GESTURE_WINDOW_MS`) combined with Chromium's native `IsUserInitiated()` (`take_with_native`), spending the ledger mark once per pop-up or external-scheme launch.
  - `WindowPlan` (`Pending` vs `NoView`) mirroring `emblem-web-wk::gesture::window_plan`.
- **`crates/emblem-web-wv2/src/dialog.rs`** (5 unit tests):
  - `Once` + `Desk` holding non-blocking WebView2 `ICoreWebView2Deferral` handles for JavaScript `Alert` / `Confirm` / `Prompt`, HTTP `BasicAuth`, and `CertError` challenges.
  - Answered **exactly once** via `Effect::AnswerDialog`, cancelled on navigation/commit/crash/view-destroy (`Desk::answer_all_of`), and guarded in `Once::drop` with `wv::guard` so no COM deferral ever leaks.
  - Bounded to `MAX_PER_VIEW` (16); coalesces repeated certificate errors for the same `(surface, host:port)`; partitions run-scoped **Visit anyway** bypasses by `(private, registrable_site)`.
  - `dialog_origin` normalizes `http(s)` origins and refuses opaque/sandboxed frames (`about:srcdoc`, `about:blank`, `data:`, `javascript:`) so an opaque iframe cannot spoof the top page's name.
  - `extract_realm` parses quoted/escaped/unquoted `realm=` from HTTP `WWW-Authenticate` headers; `cert_summary` produces fixed Emblem error text (never raw certificate text).
- **`crates/emblem-web-wv2/src/popup.rs`** (2 unit tests):
  - `Popups` + `PopupHandoff` implementing pending popup views (`PENDING_TTL = 30s`, `MAX_PENDING_PER_OPENER = 4`, `MAX_PENDING = 16`, `MAX_CLOSED = 64`), `close_by_page` graveyard (never destroying inside WebView2's own callback), `AdoptView` / `RejectView`, `drop_of(opener)`, and `prune` on `apply()` (zero timers).
  - `PopupHandoff::drop` completes any unattached `NewWindowRequested` deferral cleanly with `Handled = true` if rejected/destroyed before the new controller finishes initializing.
- **`crates/emblem-web-wv2/src/{view.rs,lib.rs}`**:
  - Wired 7 WebView2 COM handlers (every body wrapped in `wv::guard`):
    1. `NewWindowRequested`: always `SetHandled(true)`; refuses `emblem:`; routes non-web schemes (`mailto:`, `tel:`, custom protocols) to `WebEvent::ExternalScheme`; creates pending view (sharing opener's `private` and `StoreKey`) when `(gesture || allowed_site) && room` or emits `Opened { surface: None }` otherwise.
    2. `WindowCloseRequested`: emits `WebEvent::CloseRequested { tab }` or marks pending view closed-by-page (`WebError::closed_by_page` on `AdoptView`).
    3. `ScriptDialogOpening`: holds `Alert`/`Confirm`/`Prompt` via deferral (accepts `beforeunload` immediately so pages cannot trap navigation/close; silently cancels opaque frames).
    4. `PermissionRequested`: denies all (`COREWEBVIEW2_PERMISSION_STATE_DENY`, R6).
    5. `BasicAuthenticationRequested` (`ICoreWebView2_10`): holds deferral -> `DialogKind::BasicAuth` -> sets `UserName`/`Password` or cancels.
    6. `ServerCertificateErrorDetected` (`ICoreWebView2_14`): auto-allows `dialogs::cert_excused` (loopback) and per-privacy bypassed sites, silently cancels third-party subresource cert errors, holds main-frame cert errors -> `DialogKind::CertError`.
    7. `LaunchingExternalUriScheme` (`ICoreWebView2_18`): always `SetCancel(true)` and emits `WebEvent::ExternalScheme`.
  - Implemented `Effect::AdoptView`, `Effect::RejectView`, `Effect::AnswerDialog`, `Effect::GestureForTest` (refuses real worlds per R9), `WvEngine::set_popup_sites`, and buffered `held_events` replay with `rebind_tab` (1 unit test) on `AdoptView`.
- **`apps/emblem/src/app.rs`** (1-line shared commit):
  - Removed `#[cfg(target_os = "macos")]` on `self.web.page.set_popup_sites(&self.engine.snapshot().settings.popup_sites)` so Windows mirrors allowed pop-up sites identically to macOS.

## Numbers

- **`scripts/ci-local.ps1` (`ci-local: ok`):**
  - `cargo fmt --all --check`: ok
  - `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`: ok
  - `cargo xtask verify`:
    - `layers ok`
    - `never-abort ok`
    - `purity ok`
    - `unsafe ok`
    - `tests ok`: **2,701 passed; 0 failed; 2 ignored** (`+11` new tests in `emblem-web-wv2`: 26 passed)
    - `commands-complete ok` (128 commands)
  - `cargo deny check licenses bans`: `bans ok, licenses ok`

## `[decided-by-agent]`

- **Accept `beforeunload` immediately in `ScriptDialogOpening`:** WebView2 delivers `beforeunload` through `ScriptDialogOpening` (`COREWEBVIEW2_SCRIPT_DIALOG_KIND_BEFOREUNLOAD`); accepting leave immediately prevents hostile pages from trapping tab close or navigation without needing a separate `DialogKind` variant in L2.
- **Combine `Ledger::take` with Chromium's `IsUserInitiated()`:** real user clicks/keys in WebView2 arrive with Chromium's own trusted user-activation bit (`IsUserInitiated()`), while automated tests drive `Effect::GestureForTest` (`Ledger::mark`). `take_with_native` accepts either and always spends any pending ledger mark so a gesture is never double-spent.
- **Two commits in this branch:** Commit 1 adds all Windows-only `emblem-web-wv2` code (including `WvEngine::set_popup_sites`), and Commit 2 removes `#[cfg(target_os = "macos")]` on `apps/emblem/src/app.rs:902` so the tree compiles on every commit on both OSes and the single shared-code line is isolated for Mac verification.

## Needs Mac verify

- Shared file touched (1 line):
  - `apps/emblem/src/app.rs`: removed `#[cfg(target_os = "macos")]` above `self.web.page.set_popup_sites(...)`.
- Verify on macOS: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo xtask verify` (confirm zero warnings and identical macOS behavior).

## Still open

- **W2-C (next PR):** Live WebView2 integration tests (`crates/emblem-web-wv2/tests/wv2.rs`, `harness = false`, local loopback HTTP fixtures only) exercising real WebView2 pages end-to-end (R1 sleep/restore, R4 private-URL disk scan, R5 `Page.crash` -> `ContentCrashed` -> 1 Reload, `LoadFailed`, dialogs, Basic Auth, pop-ups, `ExternalScheme`) + **first Windows performance numbers** (own memory, total with `msedgewebview2.exe`, idle CPU 30 s, cold start, new tab).
- **S3 (Issue #24 minimum):** Find on page (`Effect::Find` / `FindEnd`) and page zoom verification.
- **S4:** Final Windows 0.1.0 preview package (`Emblem-0.1.0-win-x64.zip` + `Emblem-0.1.0-win-x64-setup.exe` + `SHA256SUMS.txt` + release notes) for owner to publish as `v0.1.0-win-preview.1`.
