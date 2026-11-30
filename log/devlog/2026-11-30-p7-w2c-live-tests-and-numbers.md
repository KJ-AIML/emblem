# 2026-11-30: P7 S2 / W2-C — Live WebView2 integration tests, runtime fixes, and first Windows 11 performance numbers

Branch `win/w2c-live-tests-and-numbers` (branched from `win/w2b-popups-dialogs` `3cdc36a`). Tracking issues: #42 (step **S2**), #22 (**W2**, piece 3 of 3 — completes **S2 / W2**).

Machine: Windows 11 Home 26300, `x86_64` (`AMD64`), WebView2 runtime `158.0.4370.45`, Windows SDK `10.0.26100.0`, Visual Studio 2022 Community MSVC `14.44.35207`, `rustc 1.99.0`, `cargo-deny 0.20.2`.

## What landed

Zero shared files touched beyond W2-B (`apps/emblem/**`, L0–L4, `xtask/**`, `Cargo.lock`, and all gate files untouched).

- **`crates/emblem-web-wv2/tests/wv2.rs` & `crates/emblem-web-wv2/Cargo.toml`** (`[[test]] name = "wv2" harness = false`, `#[cfg(not(windows))] fn main() {}` for macOS builds):
  - Mirrors `emblem-web-wk/tests/wk.rs`: runs real `WvEngine` + real `ICoreWebView2` views on an STA UI thread pumping Win32 messages against an in-process `127.0.0.1` loopback HTTP server (zero external network, R2/R9).
  - Default `cargo test` lists all 11 tests as ignored and exits 0; `cargo test -p emblem-web-wv2 --test wv2 --locked -- --ignored` executes all **11 live WebView2 tests (84 checks)**:
    1. `navigate_commit_title_eval_and_back_forward` (11 checks): real page load, `document.title`, JS `Eval`, `Back`, `Forward`.
    2. `refused_load_emits_load_failed_before_load_finished` (3 checks): closed loopback port emits `WebEvent::LoadFailed` strictly before `WebEvent::LoadFinished`.
    3. `sleep_and_restore_preserves_url_and_blank_ends_load` (10 checks, **R1**): hide -> `DestroyView { snapshot: true }` -> `RestoreView` reloads URL with a fresh `SurfaceId`; blank sleeping tab emits `LoadFinished` immediately.
    4. `private_tab_isolates_cookies_and_writes_nothing_to_disk` (8 checks, **R4**): InPrivate tab cannot read normal tab's cookies; visits a unique sentinel path & title, closes, shuts down WebView2, and recursively byte-scans the entire `<world>` folder (including `WebView2\`) for both UTF-8 and UTF-16LE bytes -> **0 leaks**.
    5. `distinct_profiles_isolate_cookies_and_erase_store_cleans_profile` (10 checks, **Decision 9**): `StoreKey::World` and `StoreKey::Profile(p2)` keep cookies completely separate; `EraseStore(World)` returns `Err`; `EraseStore(p2)` succeeds.
    6. `kill_content_crashes_and_reloads_cleanly` (6 checks, **R5**): `Effect::KillContentForTest` (CDP `Page.crash`) emits `WebEvent::ContentCrashed`, and a single `Effect::Reload` recovers the page cleanly on the same view.
    7. `dialogs_alert_confirm_prompt_and_opaque_frame` (12 checks): held non-blocking `Alert`, `Confirm` (Cancel -> `false`), `Prompt` (custom text), and opaque sandboxed `srcdoc` iframe silently cancelled without showing a dialog.
    8. `basic_auth_round_trip` (5 checks): HTTP 401 -> `DialogKind::BasicAuth { realm: "EmblemTest", host: "127.0.0.1" }` -> `DialogAnswer::Credentials` -> HTTP 200 `"AUTH_OK"`.
    9. `popup_without_gesture_blocked_and_with_gesture_adopted_and_closes` (9 checks): gestureless `<script>window.open(...)</script>` on load emits `Opened { surface: None, gesture: false }`; with `GestureForTest` emits `Opened { surface: Some(surf), gesture: true }`, `AdoptView` loads child page, and `window.close()` emits `CloseRequested`.
    10. `allowed_site_popup_and_external_mailto_scheme` (6 checks): `set_popup_sites` allows gestureless popup (`surface: Some`, `gesture: false`), `RejectView` cleans up cleanly; `window.open('mailto:...')` emits `WebEvent::ExternalScheme`.
    11. `warm_new_tab_and_guard_survives_panic` (4 checks, **R5**): measures warm `CreateView` & `LoadFinished` latency and proves `wv::guard` catches an unwinding callback cleanly while the live WebView2 keeps working.
- **Two real WebView2 runtime bugs caught and fixed by live testing:**
  1. **`crates/emblem-web-wv2/src/nav.rs`:** real WebView2 `158.0.4370.45` reports `IsSuccess == false` with `COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN (0)` for `net::ERR_CONNECTION_REFUSED` on loopback/refused ports. Because `load_failure(status)` is only invoked when `IsSuccess == false`, `COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN` now maps to `Some(LoadFailure::Other)` (surfacing `"Can't reach <host>"` instead of failing silently).
  2. **`crates/emblem-web-wv2/src/view.rs`:** disabled Edge's built-in error page via `settings.SetIsBuiltInErrorPageEnabled(false)` so failed navigations leave the previous page intact (matching `WebEvent::LoadFailed`'s contract) instead of replacing it with Edge's built-in error page; silenced expected CDP error log when `Page.crash` terminates the renderer before replying.

## Numbers — First Windows 11 baseline (release `target\release\emblem.exe`)

Measured on Windows 11 Home 26300 (`x86_64`), WebView2 `158.0.4370.45`, against local `127.0.0.1` loopback fixtures (zero external network), using `emblem-store` `seed_session_for_bench` (50 restored tabs: 1 Active tab loaded + 49 Records) and Win32 `GetProcessMemoryInfo(PROCESS_MEMORY_COUNTERS_EX2)` / `GetProcessTimes` / `CreateToolhelp32Snapshot` (the exact APIs of `emblem-sys-win::proc`):

| Metric | Proposed Windows budget (Plan) | Measured (release build) | Verdict |
|---|---:|---:|---|
| **Cold start to usable window** (3 runs, median) | ≤ 300 ms | **278 ms** (`[274, 279, 278]`) | **PASS** (budget confirmed) |
| **50-tab session start** | ≤ 300 ms | **276 ms** (`HTTP_HITS=2`, only tab 1 woke) | **PASS** (R1 confirmed) |
| **Own process (`emblem.exe`), 50 restored tabs** | ≤ 70 MiB Private WS | **19.45 MiB** Private WS (`19.71 MiB` after 30 s; `130.67 MiB` commit) | **PASS** (3.6× under budget; budget confirmed) |
| **Total process tree (`emblem.exe` + 6 `msedgewebview2.exe`), 50 restored tabs** | ≤ 1.5 GB (and < Edge) | **89.69 MiB** Private WS (`91.57 MiB` after 30 s; `287.11 MiB` total commit) | **PASS** |
| **Warm new tab (`wv2.rs`, warm shared env)** | ≤ 20 ms (with spare) | **0.88 ms** sync `CreateView` (`879 µs`); **56 ms** to loopback `LoadFinished` (no spare yet) | **Note:** sync UI return is < 1 ms; full controller+load without a warm spare is 56 ms |
| **Idle CPU (30 s window), WebView2 helpers (6 procs)** | < 0.5% | **0.209%** of one core (`1.615% - 1.406%`) | **PASS** |
| **Idle CPU (30 s window), `emblem.exe` own / total tree** | < 0.5% | **1.406%** own / **1.615%** total | **OPEN FINDING (upstream GPUI)** — see below |
| **App zip size (S1 release build)** | ≤ 20 MiB | **9.35 MiB** zip (`8.07 MiB` setup.exe) | **PASS** |

Process tree breakdown on the 50-tab restored session (6 `msedgewebview2.exe` descendants, exact R1 match for 1 active page):
- `emblem.exe`: `19.45 MiB` Private WS (`130.67 MiB` commit)
- `msedgewebview2.exe` (browser): `27.46 MiB` Private WS (`35.80 MiB` commit)
- `msedgewebview2.exe` (GPU): `18.50 MiB` Private WS (`75.56 MiB` commit)
- `msedgewebview2.exe` (1 renderer): `12.91 MiB` Private WS (`22.81 MiB` commit)
- `msedgewebview2.exe` (network): `6.92 MiB` Private WS (`12.13 MiB` commit)
- `msedgewebview2.exe` (storage/utility): `2.86 MiB` Private WS (`7.51 MiB` commit)
- `msedgewebview2.exe` (crashpad): `1.59 MiB` Private WS (`2.63 MiB` commit)

### Idle CPU root cause finding (`1.406%` in `emblem.exe`)
- Verified in the pinned `gpui_windows` checkout (`rev 1478fb5`, `crates/gpui_windows/src/platform.rs:429-475` and `events.rs:1361-1364`): GPUI's Windows backend starts a `VSyncProvider` thread that wakes on every monitor VSync and unconditionally invalidates every visible window even when nothing in Emblem is animating or dirty.
- All Emblem-owned Windows code (`emblem-sys-win::pressure` blocked on `WaitForMultipleObjects(..., INFINITE)`, `emblem-web-wv2` zero timers) and all 6 `msedgewebview2.exe` helper processes combined (`0.209%` over 30 s) sit well below the `0.5%` idle CPU target.
- **Budget status:** own memory (`≤ 70 MiB`), total memory (`≤ 1.5 GB`), cold start (`≤ 300 ms`), and app size (`≤ 20 MiB`) are **confirmed**. Achieving `< 0.5%` total idle CPU on Windows requires either bumping the pinned `gpui` revision once upstream `gpui_windows` stops invalidating clean windows on every VSync, or pausing VSync when idle upstream (logged in "Still open").

### Test runs
- **Live WebView2 integration suite (`cargo test -p emblem-web-wv2 --test wv2 --locked -- --ignored`):**
  - **`11 passed; 0 failed; 84 checks passed; 0 checks failed`**
- **`scripts/ci-local.ps1` (`ci-local: ok`):**
  - `cargo fmt --all --check`: ok
  - `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`: ok
  - `cargo xtask verify`: `layers ok`, `never-abort ok`, `purity ok`, `unsafe ok`, `tests ok` (**2,701 passed; 0 failed; 13 ignored**), `commands-complete ok` (128 commands)
  - `cargo deny check licenses bans`: `bans ok, licenses ok`

## `[decided-by-agent]`

- **Map `COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN` (when `IsSuccess == false`) to `LoadFailure::Other` and disable WebView2's built-in error page:** proven directly by live WebView2 `158.0.4370.45` testing, where `net::ERR_CONNECTION_REFUSED` reported `IsSuccess = false` + `WebErrorStatus = UNKNOWN (0)` and Edge's default error page replaced the tab's prior content.
- **Keep `tests/wv2.rs` `harness = false` with `#[cfg(not(windows))] fn main() {}`:** mirrors `emblem-web-wk/tests/wk.rs` and ADR-007 §1.5 so macOS builds and default `cargo test` stay green and fast while real Windows runs execute all 84 live WebView2 checks with `-- --ignored`.

## Needs Mac verify

- **Zero shared files touched** beyond W2-B (#45). Only `crates/emblem-web-wv2/{Cargo.toml,src/nav.rs,src/view.rs,tests/wv2.rs}`, `docs/emblem/windows-status.md`, and `log/devlog/2026-11-30-p7-w2c-live-tests-and-numbers.md` changed.
- Routine macOS compile check: confirm `crates/emblem-web-wv2/tests/wv2.rs` compiles cleanly as `#[cfg(not(windows))] fn main() {}` with zero clippy warnings.

## Still open

- **Windows idle CPU (`1.406%` in `emblem.exe`):** caused by pinned upstream `gpui_windows` (`1478fb5`) `VSyncProvider` unconditionally invalidating visible windows every monitor VSync; revisit on the next GPUI bump.
- **Warm spare WebView2 controller:** warm `CreateView` returns in `0.88 ms`, while cold-controller + loopback load takes `56 ms`; adding a pre-warmed spare controller later can drop end-to-end new-tab load under `20 ms`.
- **S3 (next PR, Issue #24 minimum):** Find on page (`Effect::Find` / `FindEnd`) and live page zoom verification (`Effect::SetPageZoom`).
- **S4:** Final Windows 0.1.0 preview package (`Emblem-0.1.0-win-x64.zip` + `Emblem-0.1.0-win-x64-setup.exe` + `SHA256SUMS.txt` + release notes) for owner to publish as `v0.1.0-win-preview.1`.
