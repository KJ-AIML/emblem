# 2026-11-30 — P7 Issue #53: Windows startup latency, 5.5 s outlier, clean shutdown, and 180 Hz idle CPU

Branch: `win/issue53-startup-idle` (from `origin/main` `7d206a3`, after PR #52 Windows default browser registration).
Tracks: Issue #53 (two findings surfaced by exploratory Windows benchmark Run 1 on Issue #42) + Mac's `#[cfg(windows)]` hygiene request on `apps/emblem/src/links.rs`.

## Root causes (proven by instrumentation)
1. **Intermittent ~5.2–5.6 s cold-start outlier (~20–25% of runs):**
   - Internal WebView2 timestamps showed `CreateCoreWebView2EnvironmentWithOptions` completed in `8–9 ms`, while the first `CreateCoreWebView2ControllerWithOptions` intermittently stalled for `5,202–5,237 ms` — even on brand-new unique `--world` folders with zero lingering `msedgewebview2.exe` processes and both `HWND_MESSAGE` and hidden desktop `WS_POPUP` host windows.
   - Root cause matches upstream **[MicrosoftEdge/WebView2Feedback #5796](https://github.com/MicrosoftEdge/WebView2Feedback/issues/5796)**: Edge's embedded Chromium component updater intermittently blocks ~5 s inside `ProfileNetworkContextService::ConfigureNetworkContextParamsInternal` on first controller creation.
2. **Slow first page paint (`740 ms` Run 1 / `806 ms` cold release baseline vs `366–388 ms` Chrome/Edge):**
   - `CreateCoreWebView2EnvironmentWithOptions` (~8 ms) does **not** spawn `msedgewebview2.exe`; the WebView2 browser/GPU/network process tree (~520 ms) only starts on the first `CreateCoreWebView2ControllerWithOptions` call.
   - Previously Emblem initialized GPUI DirectX/shaders (~280 ms), opened the window, waited for an async channel tick (`links::consume`), and *only then* created the WebView2 environment and controller sequentially (~280 ms + ~520 ms = ~800 ms).
   - Additionally, `HostView::place` passed `SWP_SHOWWINDOW` to `SetWindowPos` before `ShowWindow`, which could set `WS_VISIBLE` without emitting `WM_SHOWWINDOW` and leave a controller racing with `place` stuck at `IsVisible = false` / `LOW` memory target.
3. **Slow `EBWebView` folder unlock after app quit (`1,520–3,155 ms`, median `2,226 ms`):**
   - `Browser::shutdown()` did not explicitly close `WvEngine`, so `msedgewebview2.exe` waited for a broken-pipe host-death timeout before flushing and unlocking `<world>\WebView2`.
4. **Idle CPU (`~3.1–3.5%` 1-core % on a 180 Hz monitor):**
   - Per-thread Win32 `GetThreadTimes` + `GetThreadDescription` profiling proved all Emblem background threads (`emblem-store-writer`, `emblem-pressure`, `title-flush`, `emblem-net-*`) sit at `0.000%`, all 6 `msedgewebview2.exe` helpers combined sit at `0.156–0.390%`, and `emblem.exe`'s `main` (`2.968%`: `0.312%` user, `2.656%` kernel) + `VSyncProvider` (`0.312–0.781%`) accounted for almost all idle CPU.
   - Pinned upstream `gpui_windows` (`rev 1478fb5`, `platform.rs:445–483`) runs `VSyncProvider` calling `DwmFlush()` + `RedrawWindow(hwnd, RDW_INVALIDATE)` on **every** monitor VSync (**180×/sec** on a 180 Hz display), waking `main` 180×/sec to call `IDirectManipulationUpdateManager::Update`, `request_frame()`, and `ValidateRect()`.

## What landed
- **Eliminate 5.2 s component-updater stall (`crates/emblem-web-wv2/src/env.rs`):**
  - Pass `--disable-component-update` via `ICoreWebView2EnvironmentOptions::SetAdditionalBrowserArguments`. Aligns with R2 (Emblem manages its own lists/updates; Windows updates the Evergreen WebView2 Runtime out-of-band).
- **R1-safe launch pre-warm & parallel WebView2 boot (`crates/emblem-web-wv2/src/{lib.rs,view.rs}`, `apps/emblem/src/{wiring.rs,platform.rs,main.rs,links.rs}`):**
  - Added pure, cross-platform unit-tested `wiring::startup_warm_store` predicting whether cold launch will immediately open a non-private web view (openable CLI link or restored selected non-blank web tab) and returning its exact `StoreKey` (`World` / `Profile` / `Space`). Returns `None` for blank New Tab, Welcome, and internal `emblem://` launches so zero `msedgewebview2.exe` processes spawn when no web view is needed (R1).
  - Added `emblem_web_wv2::prewarm_environment(profile_dir, warm_store)` called before `gpui_platform::application()`: starts environment creation early, and when `warm_store` is `Some`, briefly pumps STA messages (`MsgWaitForMultipleObjects`, ~8 ms, 60 ms cap) and starts one `WarmSpare` controller on a private `HWND_MESSAGE` parking window so `msedgewebview2.exe` boots in parallel with GPUI DirectX/shader initialization.
  - `WvEngine::create_view_for` adopts a matching `WarmSpare` (`Ready` or `Creating`) or discards a mismatched spare immediately; `on_browser_exit`, `EraseStore`, and `shutdown` discard any spare cleanly with zero leaks.
  - Added `#[cfg(windows)] links::open_initial` (sharing `open_batch` with `links::consume`) to open CLI links synchronously during `start()` before `ui::window::open`.
  - Switched `attach_controller` to create controllers on the stable `HWND_MESSAGE` parking window and reparent cleanly via `ICoreWebView2Controller::SetParentWindow` on `on_controller_ready`.
- **Clean WebView2 shutdown (`crates/emblem-web-wv2/src/lib.rs`, `apps/emblem/src/app.rs`):**
  - Added `WvEngine::shutdown(&mut self)` (cancels downloads, clears popups, discards spare, closes all controllers & destroys container HWNDs, drops environment, destroys parking HWND), called from `Drop` and `#[cfg(windows)] Browser::shutdown()`.
- **Visibility sync fix (`crates/emblem-sys-win/src/host_view.rs`, `crates/emblem-web-wv2/src/view.rs`):**
  - Removed `SWP_SHOWWINDOW` from `HostView::place`'s `SetWindowPos` so `ShowWindow` always emits `WM_SHOWWINDOW`; added `last_visible` tracking and `WM_WINDOWPOSCHANGED` visibility sync in `emblem-web-wv2`.
- **Idle VSync `WM_PAINT` coalescing (`crates/emblem-sys-win/src/host_view.rs`, `apps/emblem/src/main.rs`):**
  - Added unit-tested `PaintGate`: passes every VSync `WM_PAINT` at full native refresh rate (180 Hz) for `500 ms` after any non-passive Win32 message, any `HostView` layout/focus call, or any `Browser` state notification (`note_paint_activity()` inside `cx.observe(&browser, ...)`), and falls back to `4 Hz` (`250 ms`) when completely idle, validating intermediate redundant VSync invalidations with `ValidateRect`.
- **Mac review hygiene (`apps/emblem/src/links.rs`):**
  - Gated `windows_path_to_file_url`, `hex_upper`, and `windows_local_html_paths_convert_and_unsafe_paths_are_refused` behind `#[cfg(windows)]`.

## `[decided-by-agent]` calls
- **Disable WebView2 Chromium component updater (`--disable-component-update`):** strictly honors R2 (no unrequested background egress from embedded Chromium) and eliminates `WebView2Feedback #5796`; Windows still updates the system Evergreen WebView2 Runtime normally.
- **Pre-warm a `WarmSpare` controller ONLY when `startup_warm_store` returns `Some(store)`:** preserves R1 strictly — opening Emblem to a blank New Tab, Welcome, or internal `emblem://` page spawns **0** `msedgewebview2.exe` processes.
- **Keep `PaintGate` strictly inside `emblem-sys-win` without patching `Cargo.toml` / `Cargo.lock`:** `Cargo.toml` and `Cargo.lock` are gate files, so eliminating the remaining ~1.5% kernel wakeup from upstream `gpui_windows::begin_vsync_thread` calling `RedrawWindow` 180×/sec requires a future upstream GPUI bump/patch coordinated by the owner.

## Verification & numbers (Windows 11 26300, release build, 180 Hz display)

| Metric | Before (`main` `7d206a3` / Run 1) | After (`win/issue53-startup-idle`) | Delta |
|---|---:|---:|---|
| Cold first-paint `rAF` (fresh profile, `n=10`) | `806 ms` (`740 ms` Run 1) | **`449.5 ms`** (`448 ms` Runs 2–10; `438–468 ms`*) | **-44% (-356 ms)** |
| Warm-profile first-paint `rAF` (`n=5`, cf. Edge `388 ms` / Chrome `366 ms`) | `740 ms` (Run 1) | **`429 ms`** (`418–453 ms`) | **-42% (-311 ms)** |
| Cold / warm first HTTP `GET` | `648 ms` | **`378.5 ms` cold / `364 ms` warm** | **-42% to -44%** |
| 5-second startup outliers (`> 2,000 ms`) | ~20–25% (1/3 Run 1; 3/12 trace) | **`0 / 42`** (0/10 cold + 0/15 trace + 0/17 live tests) | **Eliminated** |
| Post-quit `<world>\WebView2` unlock time | `2,226 ms` median (`1,520–3,155 ms`) | **`195.5 ms`** median (`108–498 ms`) | **11.4× faster** |
| R1 blank/Welcome launch `msedgewebview2.exe` count | `0` | **`0`** (`72.5 MiB` WS) | **R1 preserved** |
| 20 s idle CPU total (180 Hz, 1 static page, 1-core %) | `3.1%–3.5%` | **`1.875%`** (`emblem.exe` `1.719%`, 6 WV2 helpers `0.156%`) | **-40% to -46%** |
| `emblem.exe` `main` thread idle CPU (180 Hz) | `2.968%` (`0.312%` U / `2.656%` K) | **`1.250%`** (`0.156%` U / `1.094%` K) | **-58%** |

*\*Run 1 of the cold batch (`1,167 ms`) was the very first execution of the newly compiled `target/release/emblem.exe` (Windows Defender cold-binary scan); Runs 2–10 were `438–468 ms`.*

- **Live WebView2 integration suite** (`cargo test -p emblem-web-wv2 --test wv2 --locked -- --ignored`): **17 passed, 0 failed, 173 checks passed, 0 failed** (including new `prewarm_warm_spare_adopts_and_shutdown_unlocks`).
- **Full Windows CI gate** (`powershell -ExecutionPolicy Bypass -File scripts\ci-local.ps1`): **`ci-local: ok`** — `cargo fmt --all --check` ok, `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings` ok, `cargo xtask verify` ok (`layers ok`, `never-abort ok`, `purity ok`, `unsafe ok`, `tests ok`: **2,734 passed, 0 failed, 19 ignored** across 53 suites, `commands-complete ok (128 commands)`, `verify: OK`), `cargo deny check licenses bans` ok (`bans ok, licenses ok`).

## Still open
- Mac verification of the 5 shared files (`apps/emblem/src/{app.rs,links.rs,main.rs,platform.rs,wiring.rs}`) under `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo xtask verify`.
- Issue #53 sub-goal of `< 0.5%` idle CPU on a 180 Hz display remains blocked by pinned upstream `gpui_windows` (`rev 1478fb5`) calling `RedrawWindow` on every VSync from `VSyncProvider` (~1.09% kernel wakeup in `main` + ~0.39% in `VSyncProvider`); needs an upstream GPUI bump/patch (gate file `Cargo.toml`) or 60 Hz comparison measurement in Issue #54.
- Archive sanitized Run-1 benchmark script & JSON under `tools/bench-compare-win/` (next PR from `main`).
- Issue #55 (full real mouse/keyboard + Thai Kedmanee/Pattachote IME + DPI/path QA pass) before `preview.4`, followed by Issue #54 (repeatable Benchmark v2).
