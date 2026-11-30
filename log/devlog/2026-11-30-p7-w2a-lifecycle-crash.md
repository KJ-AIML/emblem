# 2026-11-30: P7 S2 / W2-A — WebView2 lifecycle, crash recovery, `LoadFailed`, memory pressure, and process metrics

Branch `win/w2a-lifecycle-crash-loadfailed` (branched from `win/s0-sync-main` `9242bd1`, which sits on `origin/main` `69c06a4`). Tracking issues: #42 (step **S2**), #22 (**W2**, piece 1 of 3).

Machine: Windows 11 Home 26300, `x86_64` (`AMD64`), WebView2 runtime `158.0.4370.45`, Windows SDK `10.0.26100.0`, Visual Studio 2022 Community MSVC `14.44.35207`, `rustc 1.99.0`, `cargo-deny 0.20.2`.

## What landed

Zero shared files touched beyond S0 (`apps/emblem/**`, `crates/emblem-primitives..emblem-engine/**`, `xtask/**`, `Cargo.lock`, and all gate files untouched). All changes live strictly in `crates/emblem-web-wv2` and `crates/emblem-sys-win` (both `#![cfg(windows)]` with target-gated dependencies).

- **`crates/emblem-web-wv2/src/nav.rs`** (pure, zero `unsafe`, 4 unit tests):
  - `load_failure(COREWEBVIEW2_WEB_ERROR_STATUS) -> Option<LoadFailure>` mapping all 18 WebView2 statuses to Emblem's closed `LoadFailure` enum (`NotFound`, `Refused`, `TimedOut`, `Offline`, `Other`), returning `None` for cancels, certificate errors (which have their own dialog), and auth prompts (mirroring `emblem-web-wk::delegates::load_failure`).
  - `safe_url` stripping `user:pass@` credentials and enforcing the 2 MiB URL cap.
  - `Scheme` (`Web`, `Ours`, `Other`) and `classify_scheme` / `scheme_of` blocking `emblem:` internal URLs inside WebView2.
  - `classify_crash(COREWEBVIEW2_PROCESS_FAILED_KIND) -> CrashAction` separating `BrowserProcessExited`, `RendererCrashed` (`RENDER_PROCESS_EXITED`, `RENDER_PROCESS_UNRESPONSIVE`, `FRAME_RENDER_PROCESS_EXITED`), and `AuxiliaryProcess` (GPU/utility/etc., logged only).
  - `NavTracker` tracking active `NavigationId`, pending URL, and crashed state so superseded older navigations and post-crash completions never emit stale `LoadFailed` / `LoadFinished` events (the `tab.wait` contract).
- **`crates/emblem-web-wv2/src/erase.rs`** (3 unit tests):
  - `Erasures` for `Effect::EraseStore`: refuses `StoreKey::World` ("Default") with `WebError`, refuses symlinks and path traversal outside `<profile_dir>\WebView2\EBWebView\`, calls `ICoreWebView2_13::Profile` -> `ICoreWebView2Profile2::ClearBrowsingDataAll` + `ICoreWebView2Profile8::Delete` on matching live views, removes profile folders on disk, queues still-locked folders in `<profile_dir>\pending-erase-wv2.txt` for retry on `apply()` and at startup before WebView2 opens them, and cancels queued erasures if a `StoreKey` is created again (`Erasures::cancel`).
- **`crates/emblem-web-wv2/src/view.rs` & `crates/emblem-web-wv2/src/lib.rs`**:
  - **Lifecycle (R1):** `SetIsVisible` + `ICoreWebView2_19::SetMemoryUsageTargetLevel(NORMAL | LOW)` synchronized with `WM_SHOWWINDOW` and controller creation; `DestroyView { snapshot: true }` snapshots `{ url, private, store }` (including pending/queued navigate URLs before commit) into `naps`, while `{ snapshot: false }` forgets it; `RestoreView` restores exact `private` and `store` (returning `Err` if no nap exists, and emitting `LoadFinished` immediately for a blank sleeping tab so `tab.wait` never hangs).
  - **Navigation & `LoadFailed`:** hooks `NavigationStarting` (cancels `emblem:`, tracks `NavigationId` + failing URL) and updates `NavigationCompleted` to emit `WebEvent::LoadFailed { tab, url, why }` before `WebEvent::LoadFinished { tab }` when a main-frame load fails, surfacing `"Can't reach <host>"` in Emblem's existing notice bar. Deduplicates `DocumentTitleChanged` and suppresses stale events after a crash.
  - **Crash recovery (R5):** hooks `ProcessFailed`: renderer crashes emit `WebEvent::ContentCrashed { tab }` once; browser-process exit transitions `EnvState` to `NeedsRestart`, emits `ContentCrashed` for every live view in that generation, and restarts the shared WebView2 environment cleanly on the next `CreateView` or `Reload` (reattaching the existing container `HWND` for a selected tab's single automatic reload). Flips `Capabilities::kill_for_test: true` and implements `Effect::KillContentForTest` via CDP `Page.crash` (refusing real worlds per R9).
- **`crates/emblem-sys-win/src/pressure.rs`** (3 unit tests):
  - Real Win32 `CreateMemoryResourceNotification(LowMemoryResourceNotification)` watcher thread (0% idle CPU via `WaitForMultipleObjects(&[stop_event, low_mem], false, INFINITE)`), 60 s sustained low-memory `Escalator` (`Warning` -> `Critical` -> `Normal` per Plan `c5`), marshaled onto the subscribing `!Send` UI thread via a hidden `HWND_MESSAGE` window (`PostMessageW` + `trampoline::guard`-wrapped `WNDPROC`), with clean thread join and handle teardown on `Drop`.
- **`crates/emblem-sys-win/src/proc.rs`** (7 unit tests, mirroring `emblem-sys-mac::proc`):
  - `footprint_bytes(pid)` (`GetProcessMemoryInfo` with `PROCESS_MEMORY_COUNTERS_EX2::PrivateWorkingSetSize`, fallback `PrivateUsage`), `private_commit_bytes(pid)`, `cpu_time_ns(pid)` (`GetProcessTimes`), `process_name(pid)` (`QueryFullProcessImageNameW` short filename), and `children(pid)` / `responsible_children(pid)` (recursive `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)` walk with creation-time PID-reuse guard).
- **`crates/emblem-sys-win/Cargo.toml`**: added already-locked `windows 0.62` feature flags (`Win32_Security`, `Win32_System_Diagnostics_ToolHelp`, `Win32_System_Memory`, `Win32_System_ProcessStatus`). `Cargo.lock` diff is empty.

## Numbers

- **`scripts/ci-local.ps1` (`ci-local: ok`):**
  - `cargo fmt --all --check`: ok
  - `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`: ok
  - `cargo xtask verify`:
    - `layers ok`
    - `never-abort ok`
    - `purity ok`
    - `unsafe ok`
    - `tests ok`: **2,690 passed; 0 failed; 2 ignored** (`+17` new tests across `emblem-sys-win` 23 passed and `emblem-web-wv2` 15 passed)
    - `commands-complete ok` (128 commands)
  - `cargo deny check licenses bans`: `bans ok, licenses ok`
- **Live app smoke test on Windows 11 (`target\debug\emblem.exe --world w2asmoke2`):**
  - Opened visible GPUI window (`HWND=2031882`, Peel `ICON_BIG=22022869`, `ICON_SMALL=5245859`).
  - `pressure::subscribe` active on the UI thread (zero `"memory pressure: no source"` warnings in stderr).
  - Clean `WM_CLOSE` shutdown (`EXITED=True`, `EXITCODE=0`).

## `[decided-by-agent]`

- **UI-thread marshaling for `pressure::subscribe` via `HWND_MESSAGE`:** `apps/emblem`'s `watch_memory_pressure` passes a `!Send` closure capturing GPUI's `AsyncApp`. Rather than weakening the shared `pressure::subscribe` signature across macOS/Windows, `emblem-sys-win::pressure` spawns an idle-zero-CPU Win32 wait thread and marshals `Pressure` transitions back to the subscribing UI thread via a private `HWND_MESSAGE` window whose `WNDPROC` is guarded by `trampoline::guard`.
- **Browser-process exit recovery on `Effect::Reload`:** when `BROWSER_PROCESS_EXITED` fires, `emblem-engine`'s `on_crash` issues `Effect::Reload` (not `DestroyView` + `CreateView`) for the selected tab's single automatic reload (R5). `WvEngine::reload_view` detects stale `env_generation`, restarts the shared WebView2 environment once, and reattaches a fresh controller onto the tab's existing container `HWND` so the selected tab recovers seamlessly.
- **`Effect::EraseStore { key: StoreKey::World }` returns `Err`:** matches `emblem-web-wk::erase::Erasures::start` rather than silently succeeding.

## Needs Mac verify

- **Zero shared files touched** beyond S0 (`win/s0-sync-main`, PR #43). Every file added/modified in W2-A is inside `crates/emblem-web-wv2/**`, `crates/emblem-sys-win/**`, `docs/emblem/windows-status.md`, or `log/devlog/**`.
- Mac verification needed only as a routine workspace compile/verify check confirming `#![cfg(windows)]` hygiene holds on macOS (`Cargo.lock` unchanged).

## Still open

- **W2-B (next PR):** Pop-ups (`NewWindowRequested`, `WindowCloseRequested`, `AdoptView`/`RejectView`, `GestureForTest`, `set_popup_sites`), dialogs (`ScriptDialogOpening`, `BasicAuthenticationRequested`, `ServerCertificateErrorDetected`, `PermissionRequested` deny-all), and external schemes (`LaunchingExternalUriScheme`).
- **W2-C:** Live WebView2 integration tests (`crates/emblem-web-wv2/tests/wv2.rs`, `harness = false`, local loopback fixtures only) proving R1 sleep/restore, R4 private-URL disk scan, R5 `Page.crash` -> `ContentCrashed` -> 1 Reload, `LoadFailed`, pop-ups/dialogs + **first Windows performance numbers** (own memory, total with `msedgewebview2.exe`, idle CPU 30 s, cold start, new tab).
- **S3 (Issue #24 minimum):** Find on page (`Effect::Find` / `FindEnd`) and page zoom verification.
- **S4:** Final Windows 0.1.0 preview package (`Emblem-0.1.0-win-x64.zip` + `Emblem-0.1.0-win-x64-setup.exe` + `SHA256SUMS.txt` + release notes) for owner to publish as `v0.1.0-win-preview.1`.
