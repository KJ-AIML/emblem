# Emblem on Windows: status

Updated: 2026-11-27 by the Windows agent (Gemini).
Machine: Windows 11 Home 26300, x86_64 (`AMD64`), WebView2 runtime `158.0.4370.33`, Windows SDK `10.0.26100.0` (`fxc.exe` present), Visual Studio 2022 Community MSVC `14.44.35207`, `rustc 1.99.0`.
Based on `main`: `83e4dc2` (W0-G PR #34 merged: 2026-11-27).

## Steps

| Step | Branch | State | Last commit | Notes |
|---|---|---|---|---|
| W0-S | `win/w0-cfg` | merged (`9b7ab76`) | `b66723e` | PR #32 merged (Mac + Windows green, #19 closed). |
| W0-G | `w0g` (Mac) | merged (`83e4dc2`) | `9a5dedb` | PR #34 merged (#20 closed); `scripts/ci-local.ps1` and `cargo xtask verify` verified green on real Windows 11 (`layers`, `never-abort`, `purity`, `unsafe`, `tests` [102 xtask tests], `commands-complete` 128, `cargo deny`) and GitHub Actions `windows-latest`. |
| W1 | `win/w1-window` | in progress (shared prep ready) | `0fb1fb9` | Shared prep `b6` (`Keymap::for_pc`), `b1` (`data_root` + `profile_dir_in`), and `b7` (`platform.rs` facade + `WkEngine::native_view`) complete and green on Mac + Windows CI (PR #33). Owner approved ADR-007 and W1 deps (`webview2-com`, `windows` `0.62`) on 2026-11-27; building `emblem-sys-win` + `emblem-web-wv2` next. |
| W1b | — | not started | — | Script pipe (#17). |
| W2 | — | not started | — | Tabs, sleep, session, crashes, profiles, private, first numbers (#22). |
| W3 | — | not started | — | Shield + isolated-world proof + user scripts (#23). |
| W4 | — | not started | — | Page tools (#24). |
| W5 | — | not started | — | Passwords on Windows (#25); P4 is already merged on `main`. |
| W6 | — | not started | — | Packaging + updater (#26). |

## Needs Mac verify (shared code)

All four shared-code commits on `win/w1-window` (zero behavioural change on macOS; zero gate files edited; `Cargo.lock` untouched):

- `b151f4d` `feat(P7-W1): add pure Keymap::for_pc for Windows bindings (audit b6)`: `crates/emblem-blueprint/src/keymap.rs` (`+3` tests, 2/2 mutations killed; `Keymap::default()` unchanged).
- `9f4154f` `feat(P7-W1): add pure data_root and profile_dir_in for macOS and Windows (audit b1)`: `crates/emblem-store/src/lib.rs` (`+2` tests, 2/2 mutations killed; kept `profile_dir(home, world)` intact because gate file `xtask/src/bench/mod.rs:302` calls it).
- `53fefcc` `refactor(P7-W1): rename WkEngine::ns_view to native_view (audit b7)`: `crates/emblem-web-wk/src/lib.rs`, `crates/emblem-web-wk/src/view.rs`, `crates/emblem-web-wk/tests/wk.rs`, `apps/emblem/src/ui/page_slot.rs` (mechanical rename; `appkit.ns_view` untouched).
- `0fb1fb9` `refactor(P7-W1): route apps/emblem platform calls through platform.rs facade (audit b7)`: `apps/emblem/src/platform.rs` + 33 files in `apps/emblem/src/` (mechanical routing of `emblem_sys_mac::` → `crate::platform::sys::` and `WkEngine`/`DownloadSetup`/`EventSink`/`wk::set_sink` → `crate::platform`; `update_flow_tests.rs`'s Mac-only `emblem_web_wk::config` lookup left in place to avoid unused imports in the bin target).

Note for Mac verification:
- `Cargo.lock` is untouched (`--locked` stayed green throughout).
- On macOS, `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo xtask verify` should pass cleanly with `+5` tests (`+3` in `emblem-blueprint`, `+2` in `emblem-store`).
- **Especially verify `53fefcc` and `0fb1fb9`** since `emblem-web-wk` and macOS modules of `apps/emblem` cannot be compiled on Windows.

## Proposed gate changes (for the Mac controller, after the owner's OK — issue #20 / W0-G)

None of these gate files were edited on `win/w0-cfg`. Exact proposed changes once ADR-007 is accepted:

### 1. `xtask/Cargo.toml`
Move `emblem-sys-mac.workspace = true` into `[target.'cfg(target_os = "macos")'.dependencies]`:

```diff
--- a/xtask/Cargo.toml
+++ b/xtask/Cargo.toml
@@ -16,7 +16,6 @@ emblem-engine.workspace = true
 emblem-blueprint.workspace = true
 # `cargo xtask bench`: process memory and CPU (sys-mac `proc`), the world's profile folder and
 # socket and the seeded session (store), world names (primitives).
-emblem-sys-mac.workspace = true
 emblem-store = { workspace = true, features = ["bench-seed"] }
 emblem-primitives.workspace = true
 serde.workspace = true
@@ -29,6 +28,9 @@ sha1_smol.workspace = true
 image.workspace = true
 toml = { version = "1", default-features = false, features = ["parse", "display", "serde"] }
 
+[target.'cfg(target_os = "macos")'.dependencies]
+emblem-sys-mac.workspace = true
+
 [dev-dependencies]
 # Params types of the gate's own test commands.
 schemars.workspace = true
```

### 2. `xtask/src/main.rs`
Gate `bench`, `bundle`, `icon`, `sign_setup` modules and dispatch arms on `#[cfg(target_os = "macos")]`; on other OSes print a message and exit 2:

```diff
--- a/xtask/src/main.rs
+++ b/xtask/src/main.rs
@@ -27,15 +27,19 @@
 use std::path::{Path, PathBuf};
 use std::process::{Command, ExitCode};
 
+#[cfg(target_os = "macos")]
 mod bench;
+#[cfg(target_os = "macos")]
 mod bundle;
 mod commands_complete;
+#[cfg(target_os = "macos")]
 mod icon;
 mod layers;
 mod lex;
 mod never_abort;
 mod purity;
+#[cfg(target_os = "macos")]
 mod sign_setup;
 #[cfg(test)]
 mod testdir;
@@ -348,13 +352,22 @@ fn main() -> ExitCode {
             ExitCode::SUCCESS
         }
         Some("verify") => run_verify(&repo_root(), args.get(1..).unwrap_or_default()),
+        #[cfg(target_os = "macos")]
         Some("bench") => bench::run(&repo_root(), args.get(1..).unwrap_or_default()),
+        #[cfg(target_os = "macos")]
         Some("bundle") => bundle::run(&repo_root(), args.get(1..).unwrap_or_default()),
+        #[cfg(target_os = "macos")]
         Some("sign-setup") => {
             sign_setup::run();
             ExitCode::SUCCESS
         }
+        #[cfg(target_os = "macos")]
         Some("icon") => icon::run(&repo_root(), args.get(1..).unwrap_or_default()),
+        #[cfg(not(target_os = "macos"))]
+        Some(cmd @ ("bench" | "bundle" | "sign-setup" | "icon")) => {
+            eprintln!("cargo xtask {cmd}: macOS only for now (P7 adds the Windows variant in W2/W6)");
+            ExitCode::from(2)
+        }
         Some(other) => {
             eprintln!("xtask: unknown command `{other}`\n\n{USAGE}");
             ExitCode::from(2)
```

### 3. `xtask/src/verify.rs`
Exclude the two macOS-only crates from `test_args()` on Windows (and mirror in `tests_gate_runs_the_whole_workspace`):

```diff
--- a/xtask/src/verify.rs
+++ b/xtask/src/verify.rs
@@ -54,7 +54,20 @@ pub fn selected(gate: &str, opts: &Options) -> bool {
 /// `cargo test` arguments of the `tests` gate: the whole workspace, nothing excluded. (The P0
 /// spike is outside the workspace, so there is nothing to exclude.)
 pub fn test_args() -> Vec<&'static str> {
-    vec!["test", "--workspace", "--locked"]
+    #[cfg(windows)]
+    {
+        vec![
+            "test",
+            "--workspace",
+            "--exclude",
+            "emblem-sys-mac",
+            "--exclude",
+            "emblem-web-wk",
+            "--locked",
+        ]
+    }
+    #[cfg(not(windows))]
+    {
+        vec!["test", "--workspace", "--locked"]
+    }
 }
```
Update `tests_gate_runs_the_whole_workspace` to expect `--exclude emblem-sys-mac --exclude emblem-web-wk` on `#[cfg(windows)]` and zero `--exclude` flags on `#[cfg(not(windows))]`.

### 4. `xtask/src/layers.rs`
Register the two Windows L5 crates and restrict `windows*` / `webview2-com*`:

```diff
--- a/xtask/src/layers.rs
+++ b/xtask/src/layers.rs
@@ -44,6 +44,8 @@ pub const TABLE: &[(&str, Class)] = &[
     ("emblem-engine", Class::Layer(4)),
     ("emblem-sys-mac", Class::Layer(5)),
     ("emblem-web-wk", Class::Layer(5)),
+    ("emblem-sys-win", Class::Layer(5)),
+    ("emblem-web-wv2", Class::Layer(5)),
     ("emblem-net", Class::Layer(5)),
     ("emblem-testkit", Class::Testkit),
     ("emblem", Class::Binary),
@@ -71,14 +73,24 @@ pub const RESTRICTED: &[(&str, &[&str], &str)] = &[
     ),
     (
         "gpui",
-        &["emblem", "emblem-sys-mac"],
-        "gpui draws the window: only apps/emblem and emblem-sys-mac use it. Expose a trait from emblem-engine instead.",
+        &["emblem", "emblem-sys-mac", "emblem-sys-win"],
+        "gpui draws the window: only apps/emblem, emblem-sys-mac and emblem-sys-win use it. Expose a trait from emblem-engine instead.",
     ),
     (
         "objc2*",
         &["emblem-sys-mac", "emblem-web-wk"],
         "the Objective-C bindings are unsafe territory: only the two unsafe crates use them (ADR-002, R8).",
     ),
+    (
+        "windows*",
+        &["emblem-sys-win", "emblem-web-wv2"],
+        "the Windows bindings are unsafe territory: only the two Windows platform crates use them (ADR-007, R8).",
+    ),
+    (
+        "webview2-com*",
+        &["emblem-sys-win", "emblem-web-wv2"],
+        "the WebView2 COM bindings are unsafe territory: only the Windows platform crates use them (ADR-007, R8).",
+    ),
     ("reqwest", &["emblem-net"], NET_ONLY),
     ("hyper", &["emblem-net"], NET_ONLY),
     ("hyper-util", &["emblem-net"], NET_ONLY),
@@ -93,6 +105,8 @@ pub const RESTRICTED: &[(&str, &[&str], &str)] = &[
             "emblem-engine",
             "emblem-sys-mac",
             "emblem-web-wk",
+            "emblem-sys-win",
+            "emblem-web-wv2",
             "emblem-net",
             "emblem-testkit",
             "emblem",
@@ -107,6 +121,8 @@ pub const RESTRICTED: &[(&str, &[&str], &str)] = &[
             "emblem-engine",
             "emblem-sys-mac",
             "emblem-web-wk",
+            "emblem-sys-win",
+            "emblem-web-wv2",
             "emblem-net",
             "emblem-testkit",
             "emblem",
@@ -117,8 +133,8 @@ pub const RESTRICTED: &[(&str, &[&str], &str)] = &[
     ),
     (
         "gpui-*",
-        &["emblem", "emblem-sys-mac"],
-        "GPUI's own crates draw the window like gpui: only apps/emblem and emblem-sys-mac use them. Expose a trait from emblem-engine instead.",
+        &["emblem", "emblem-sys-mac", "emblem-sys-win"],
+        "GPUI's own crates draw the window like gpui: only apps/emblem, emblem-sys-mac and emblem-sys-win use them. Expose a trait from emblem-engine instead.",
     ),
 ];
```
Update `layers::tests` (`table_has_the_crates_of_adr_001` and add a test for `windows*` / `webview2-com*` restrictions and `emblem-sys-win` / `emblem-web-wv2` L5 sibling checks).

### 5. `xtask/src/purity.rs`
Forbid `windows*` and `webview2*` in L0–L2:

```diff
--- a/xtask/src/purity.rs
+++ b/xtask/src/purity.rs
@@ -64,6 +64,14 @@ const FORBIDDEN_CRATES: &[(&str, &str)] = &[
         "objc2*",
         "L0-L2 know no OS: only the two unsafe crates use objc2",
     ),
+    (
+        "windows*",
+        "L0-L2 know no OS: only the Windows platform crates use windows*",
+    ),
+    (
+        "webview2*",
+        "L0-L2 know no OS: only emblem-web-wv2 uses webview2*",
+    ),
 ];
```
Add `windows::Win32::...` and `webview2_com::...` assertions to `forbidden_crates_are_flagged_at_the_path_root`.

### 6. `xtask/src/unsafe_gate.rs` and root `Cargo.toml`
- `xtask/src/unsafe_gate.rs`:
  - Add `("emblem-sys-win", "child HWND hosting, overlays, memory pressure, process stats, script pipe, Credential Manager, Windows Hello, updater system half")` and `("emblem-web-wv2", "WebView2 WebEngine, rule filters, user scripts")` to `UNSAFE_ALLOWED`.
  - Add `("emblem-sys-win", "trampoline")` and `("emblem-web-wv2", "wv")` to `GUARDS`.
  - Note: `xtask/src/main.rs::gate_unsafe` already skips `UNSAFE_ALLOWED` rows whose crate is not yet in the workspace (`let Some(c) = ... else { continue; };`), so registering all four crates before W1 works cleanly; once `emblem-sys-win` and `emblem-web-wv2` exist, `gate_unsafe` automatically verifies all four lint tables against the root.
  - Update `LintDrift` / `NoWorkspaceLints` fix messages to name the four unsafe crates (ADR-002, ADR-007) and update `allow_list_rows_have_reasons_and_guards` + `unsafe_lint_tables_agree` tests for the four-crate list.
- Root `Cargo.toml` lines 113–114 comment:
  Update "emblem-sys-mac and emblem-web-wk (ADR-002) repeat this table ... Keep the three in step." to include `emblem-sys-win` and `emblem-web-wv2` (ADR-007): "Keep the five in step."

### 7. `.github/workflows/ci.yml` and `scripts/ci-local.ps1`
- `.github/workflows/ci.yml`: add a `check-windows` job (`runs-on: windows-latest`) running pinned Rust `1.99.0` (`rustfmt`, `clippy`), `cargo-deny@0.20.2`, `cargo fmt --all --check`, `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`, `cargo xtask verify`, and `cargo deny check licenses bans`; add `check-windows` to `ci-ok`'s `needs: [check, check-windows]` and verify both succeeded.
- `scripts/ci-local.ps1`: PowerShell twin of `scripts/ci-local.sh` running `cargo fmt --all --check`, `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`, `cargo xtask verify`, and `cargo deny check licenses bans` (checking `cargo deny --version` upfront and exiting non-zero on any failure).

## Owner items

1. **Accept ADR-007** (`docs/decisions/ADR-007-windows-platform.md`, status Proposed): unsafe allow-list of four crates, `windows*`/`webview2-com*` restrictions, script-pipe trust rule, `%LOCALAPPDATA%` data root, and one WebView2 user-data folder per world with WebView2 profiles per Emblem profile.
2. **Approve and land W0-G** (#20): the gate patch proposed above (`xtask/**`, `.github/workflows/ci.yml`, `scripts/ci-local.ps1`, root `Cargo.toml` lint-table comment).
3. **Upcoming W1 dependencies (not added yet):** approve `webview2-com` (+ `webview2-com-sys`, `webview2-com-macros`, MIT) and direct `windows` `0.62` (`windows` `0.62.2` is the only active `windows` crate on `x86_64-pc-windows-msvc`, brought in by `gpui`, `gpui_windows`, and `accesskit_windows` — we will pin direct use to `0.62` and pick the `webview2-com` release built on `windows` `0.62`).

## API the app now needs from `emblem-sys-win` / `emblem-web-wv2`

*(Mac controller adds rows when a Mac phase adds a call; P4 is already merged on `main` at `9d55f74`, so the W1 facade commit b7 will match the current `apps/emblem` surface including P4 vault hooks.)*

## Incoming changes

*(The Mac controller writes here.)*

- 2026-11-27, Mac controller, **W0-G (#20) is written** (owner said ok; branch `w0g`, PR to follow): your seven proposals applied as written, plus one fix: `xtask/src/testdir.rs` is now `#[cfg(test)]` + `#[cfg(target_os = "macos")]` because only the macOS-only modules' tests use it (otherwise `dead_code` fails clippy `-D warnings` on Windows). Rows for `emblem-sys-win` and `emblem-web-wv2` are in `layers`, `purity` and `unsafe` (they apply when W1 creates the crates). `.github/workflows/ci.yml` has a `check-windows` job and `ci-ok` needs both jobs; `scripts/ci-local.ps1` added. Mac: fmt, clippy, `cargo xtask verify` ok, xtask tests 160 (155 + 5 new; 4 mutations of the new rows are caught); xtask also compiles and passes clippy `-D warnings` for `x86_64-pc-windows-gnu`. **Your job after the merge: run `pwsh scripts/ci-local.ps1` on the PC and put the result in this file;** a failing gate or an `xtask` test (a `/` path in a test, say) is a finding for the Mac controller to fix (gate files). ADR-007 is still Proposed (the owner decides).
- 2026-11-27, Mac controller: W0-S (`win/w0-cfg`, PR #32) verified on the Mac: `cargo fmt --check` ok, `cargo xtask verify` ok (128 commands), tests 2,975 passed / 0 failed / 149 ignored against 2,974 / 0 / 149 on `main` (+1 = your new `page_tools` test; nothing lost). ONE FIX needed on the Mac and made by the controller (commit `fe0fef1`): `clippy --workspace --all-targets -- -D warnings` failed with 10 `unwrap_used` errors in `emblem-bench`'s tests, because clippy's allow-unwrap-in-tests applies only to a module whose attribute is exactly `#[cfg(test)]`, not to `#[cfg(all(test, unix))]`. It is now `#[cfg(test)]` and `#[cfg(unix)]` on two lines (same meaning; also in `emblem-mcp` `fakes` and `apps/emblem` `profile_tests`, `update_flow_tests`). Rule for next time: never write `cfg(all(test, ...))` on a module; use two attributes. Please pull it and re-run your Windows clippy to confirm nothing changed there. Docs refreshed in `main` after `9d55f74`: `docs/emblem/windows-handoff.md` (new section 0 "State of main", sections 3.3 and 6 corrected: GitHub is the way to get and send code, do not enable the repo's pre-push hook on Windows), `CONTRIBUTING-WINDOWS.md`, the plan's Base note. Merge `main` into your branch to get them.
- `main` = `9d55f74` has P4 passwords: 64 `Effect` variants (was 50), 32 `WebEvent` variants, 128 commands, the vault ports `VaultStore`, `Authenticator`, `SecretBoard` in `crates/emblem-engine/src/ports.rs`, `Capabilities::{sign_in_forms, passkeys}`. The updater follows GitHub Releases' redirect to its CDN (ADR-008, Proposed). P5b (split view, several windows) and P6x (extensions) are paused: no new `Effect` variants are coming soon.
