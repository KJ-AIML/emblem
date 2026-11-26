# ADR-007: Windows platform crates, script pipe, data root, and WebView2 stores

- **Status:** Proposed 2026-11-27
- **Date:** 2026-11-27
- **Decided by:** the Windows agent (Gemini), under the owner's delegation ("up to your call", ADR-001 section 5). The owner accepts or rejects it; the W0-G gate patch (`xtask/**`, `.github/**`, `scripts/**`, root `Cargo.toml` lint-table comment) waits for the owner's acceptance.
- **Changes:** supersedes ADR-002's two-crate unsafe allow-list with four crates (as ADR-002 item 5 provides); adds Windows crate restrictions (`windows*`, `webview2-com*`, and `emblem-sys-win` for `gpui`/`gpui-*`) to the `layers` and `purity` gates; defines the Windows script-pipe trust rule (ADR-001 F13, R9), data root (R9), and WebView2 user-data/profile layout (R1, R4, R9).
- **Plan:** `docs/plans/2026-11-24-emblem-p7-windows-plan.md` (audit b1, b2, b3, a10; decisions 1, 2, 9, 10).

Labels as in ADR-001: **[call]** is the designer's choice, open to change.

## Context

Emblem's Windows port (P7) hosts pages in Microsoft Edge WebView2 inside a GPUI window (`gpui_windows`) behind the same `WebEngine` port and layered architecture that macOS uses. Four platform-specific questions need an ADR before the Windows crates and W0-G gates land:

1. **Unsafe code (R8, ADR-002):** hosting child `HWND`s, managing owned pop-up overlays, creating DACL-protected named pipes, reading process memory/CPU stats, calling Credential Manager / Windows Hello, and driving WebView2 COM interfaces (`webview2-com` and `windows`) require `unsafe` FFI and COM callbacks. ADR-002 item 5 explicitly requires a superseding ADR to add `emblem-sys-win` and `emblem-web-wv2` to the unsafe allow-list.
2. **Script surface on Windows (F13, R9):** Rust's standard library has no Unix domain sockets on Windows, and `getpeereid` / POSIX `0700` modes do not exist. `emblem-bench` and `emblem-mcp` must stay `unsafe_code = "forbid"` and must not link the window stack (`emblem-sys-win`), yet both sides must verify the peer is the same local user before exchanging commands or page text.
3. **Profile storage location (R9):** Windows has no `$HOME/Library/Application Support`.
4. **WebView2 process and storage isolation (R1, R4, R9):** every separate WebView2 user-data folder launches its own Chromium browser, GPU, and network process tree, which would multiply fixed memory overhead if created per Emblem profile.

## Decision

### 1. Unsafe allow-list expanded to four platform crates [call] (R8, supersedes ADR-002 item 2)

1. `unsafe_code = "forbid"` stays in `[workspace.lints.rust]` and applies to every crate except four L5 platform crates:
   - `emblem-sys-mac`: macOS system layer (NSView hosting, overlays, memory pressure, keychain, Touch ID, updater system half).
   - `emblem-web-wk`: macOS web engine (`WKWebView`, content rule lists, user scripts).
   - `emblem-sys-win`: Windows system layer (child `HWND` hosting, owned overlays, DPI/chrome helpers, memory pressure, process stats, named-pipe server, Credential Manager, Windows Hello, clipboard, recycle bin, updater system half).
   - `emblem-web-wv2`: Windows web engine (`WvEngine: WebEngine` over `webview2-com`).
2. `emblem-sys-win` and `emblem-web-wv2` are L5 siblings: **L5 crates never depend on each other** (ADR-001 "Crate tree"). `apps/emblem` wires them together via opaque `SurfaceId`s and `native_view(surface)` / `HostView::place`, mirroring the macOS split.
3. Both Windows crates repeat the root lint tables in their manifests with `[lints.rust] unsafe_code = "deny"` and `[lints.clippy] undocumented_unsafe_blocks = "deny"` (keeping all five manifests in step: root `Cargo.toml` plus the four platform crates). Every `unsafe` block, `unsafe fn`, `unsafe impl`, `unsafe trait`, and `unsafe extern` block carries a `// SAFETY:` line directly above it.
4. **Trampoline rule (R5):** every OS or WebView2 callback into Rust (window procedures, `SetWindowSubclass` callbacks, and every `webview2-com` `*Handler::create` COM callback closure) starts with its crate's panic-catching guard: `trampoline::guard` in `emblem-sys-win` and `wv::guard` in `emblem-web-wv2`. A panic never unwinds across FFI.
5. **Cross-platform workspace hygiene:** `emblem-sys-win` and `emblem-web-wv2` place `#![cfg(windows)]` at the top of `src/lib.rs`, list Windows-only dependencies under `[target.'cfg(windows)'.dependencies]`, and guard `harness = false` integration tests with a `#[cfg(not(windows))] fn main() {}` beside `#[cfg(windows)] fn main()`, so the macOS workspace builds without excluding them.

### 2. Restricted Windows dependencies (`layers` and `purity`) [call]

- In `xtask/src/layers.rs`:
  - Register `emblem-sys-win` and `emblem-web-wv2` at `Class::Layer(5)`.
  - Restrict `windows`, `windows-core`, `windows-sys` (`windows*`) and `webview2-com*` to `emblem-sys-win` and `emblem-web-wv2` only (mirroring `objc2*` for macOS).
  - Add `emblem-sys-win` to the `gpui` and `gpui-*` allow-lists alongside `emblem` and `emblem-sys-mac`.
  - Add `emblem-sys-win` and `emblem-web-wv2` to the `tokio` and `tokio-util` allow-lists (L5 crates, above L3).
- In `xtask/src/purity.rs`:
  - Add `windows*` and `webview2*` to `FORBIDDEN_CRATES` for L0–L2.
- Both Windows crates depend on the exact `windows` major/minor version that pinned GPUI uses (`0.62`), verified with `cargo tree -d`, so there is only one copy of `windows` in the dependency graph.

### 3. Script pipe naming and mutual trust rule [call] (F13, R9)

1. **Pipe name (pure L3 rule, `emblem_store::pipe_name`):**
   `\\.\pipe\emblem-<user-tag>-<world>` where `<user-tag>` is the first 16 lowercase hex characters of `SHA-256(user_sid_string)`. Two local accounts on the same machine never collide on a pipe name.
2. **Server authentication and anti-squatting (`emblem-sys-win::pipe`):**
   - Create the pipe with `CreateNamedPipeW`, `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS`, and a `SECURITY_ATTRIBUTES` DACL granting access **only** to the current user's SID. If another process has already squatted the pipe name, bind fails closed, logs the reason, and never falls back to another name.
   - On each accepted client, query `GetNamedPipeClientProcessId` and verify that the client process token's user SID equals the server's own SID; otherwise close the connection before reading any bytes.
3. **Client verification without `unsafe` (`emblem-bench`, `emblem-mcp`, `xtask bench`):**
   - At bind time, the server generates 32 cryptographically random bytes and writes them as a hex line into `<profile>\script.token` inside the world's profile folder (which inherits a user-only ACL under `%LOCALAPPDATA%`), deleting the file on clean shutdown.
   - Upon accepting a connection, the server sends that token line first before reading any request.
   - Clients open the pipe with standard `std::fs::OpenOptions` (keeping `emblem-bench` and `emblem-mcp` completely `unsafe_code = "forbid"` with no dependency on `emblem-sys-win`), read the first line, and compare it against `<profile>\script.token` before sending any command or page text. A missing token file or mismatched token fails closed as unreachable/foreign.
   - After the token handshake, the newline-delimited JSON line protocol (`{"id","cmd","params"}` / `{"id","ok"|"err"}`) is identical to macOS.

### 4. Windows data root [call] (R9)

- `emblem_store::data_root(platform, env) -> Option<PathBuf>` selects:
  - macOS: `$HOME/Library/Application Support`
  - Windows: `%LOCALAPPDATA%` (non-roaming local app data, so large WebView2 caches never sync into roaming profiles)
- `emblem_store::profile_dir(root, world)` joins `world.folder_name()` (`Emblem`, `Emblem (dev)`, `Emblem (t1)`).
- Every debug build without `--world`, every run from `target\`, and every `--world NAME` run uses its own world folder under `%LOCALAPPDATA%` and never reads or writes the real profile or Edge/Chrome data (R9).

### 5. WebView2 user-data folder and profile layout [call] (R1, R4, R9)

1. **One WebView2 user-data folder per world:** `<world profile folder>\WebView2\`. This keeps every test world's WebView2 state strictly inside its world folder (R9) and spawns one shared browser/GPU/network process tree per running Emblem world instead of multiplying fixed overhead per profile (R1).
2. **One WebView2 profile per Emblem profile:** each normal tab's controller options set `put_ProfileName(<ProfileId>)`, isolating cookies and site storage between Emblem profiles within the world's shared WebView2 environment. `EraseStore` clears browsing data on that profile (`ICoreWebView2Profile2::ClearBrowsingDataAll`); `DeleteProfile` deletes it (`ICoreWebView2Profile8::Delete`) after closing its views.
3. **Private tabs (R4):** private tabs set `put_IsInPrivateModeEnabled(true)` on their controller options (WebView2's in-memory InPrivate profile). R4 verification scans the entire `<world profile folder>` — including `WebView2\` — to confirm zero bytes of private URLs or titles reach disk.

## Alternatives considered

- **Separate WebView2 user-data folder per Emblem profile:** rejected because each user-data folder starts a separate `msedgewebview2.exe` browser/GPU/network process tree, violating R1's memory priority.
- **AF_UNIX sockets on Windows instead of named pipes:** rejected because Rust's `std::os::unix::net` is Unix-only, Windows `AF_UNIX` has no `getpeereid` equivalent without Win32 `SIO_AF_UNIX_GETPEERPID` + `unsafe`, and named pipes natively enforce `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS`, and per-SID DACLs.
- **Letting `emblem-bench` and `emblem-mcp` depend on `emblem-sys-win` for server SID checks:** rejected because `emblem-sys-win` pulls in `gpui` (the window stack) and because the `<profile>\script.token` handshake authenticates the server cleanly in safe Rust.
- **Putting profiles in `%APPDATA%` (Roaming):** rejected because WebView2 caches and `emblem.redb` are large machine-local files that should not roam.

## Consequences

- `xtask/src/unsafe_gate.rs`, `xtask/src/layers.rs`, `xtask/src/purity.rs`, `xtask/src/verify.rs`, and `.github/workflows/ci.yml` need the W0-G gate patch once the owner accepts this ADR.
- Adding `webview2-com` and direct `windows` dependencies in W1 still requires owner sign-off against `deny.toml` and `THIRD_PARTY_NOTICES.md`.
- On macOS, nothing changes in ADR-001 through ADR-005 or in the macOS runtime behaviour.
