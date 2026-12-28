# Code map: where to put code

This page says where things live and which files a typical change touches. It was checked against the code on 2026-11-23 (branch `p4`); line numbers drift, so search for the names. The design is `docs/decisions/ADR-001-emblem-design.md`; the rules are in `AGENTS.md` and `CONTRIBUTING.md`.

## 1. Crates and layers

```text
L0 crates/emblem-primitives  typed ids, SiteUrl, ErrorCode, Clock trait                  pure
L1 crates/emblem-blueprint   settings schema + defaults, flags, keymap, budgets          pure
L2 crates/emblem-domain      tabs, session, address field, shield, history, bookmarks,   pure
                             reader, update rules, vault offers, internal pages
L3 crates/emblem-store       the only redb user: tables, Persisted<T>, the writer, socket path rule
L4 crates/emblem-engine      Command trait, Registry, Engine::execute, Effect, ports (traits only)
L5 crates/emblem-net         the only crate that opens a connection (Purpose + host rule)
L5 crates/emblem-sys-mac     macOS system layer: NSView hosting, overlays, keychain, ...  unsafe allowed, macOS only
L5 crates/emblem-web-wk      WebEngine for macOS: WKWebView                               unsafe allowed, macOS only
T  crates/emblem-testkit     fake web engine, clock, host, vault, stopwatch (dev-dependency only)
apps/emblem                  the GPUI app: views; every action is Engine::execute
apps/emblem-bench            CLI over the script socket (test worlds)
apps/emblem-mcp              MCP server (stdio) over the same socket (test worlds)
xtask                        the gates, the bench, the bundle (gate files)
```

Layer rules (checked by `cargo xtask verify`, gates `layers` and `purity`):

- A crate uses only crates above it. L5 crates never depend on each other.
- L0-L2 do no I/O: no `std::fs`/`net`/`process`/`thread`, no `SystemTime`/`Instant`, no `tokio`, `redb`, `gpui`, `objc2`, `windows`.
- `redb` only in `emblem-store`; `gpui` only in `apps/emblem` and `emblem-sys-mac`; `objc2*` only in the two Mac crates; HTTP and TLS crates only in `emblem-net`.
- Engine commands use no store item except `Persisted` and `Record`.
- Commands do no I/O: they return events and `Effect`s; the engine applies effects through the ports.

## 2. Recipes

### Add a command

1. Write the command in `crates/emblem-engine/src/cmds/<group>.rs`: a type that implements `Command` (`crates/emblem-engine/src/command.rs`, `trait Command`): `ID` (`<entity>.<verb>`, camelCase verb, checked by `is_valid_id` in `registry.rs`), `KIND`, `ACCESS`, `SURFACES` (`Surfaces::UI`, `SCRIPT`, `INTERNAL`; vault commands are UI only, R3, refused by `Registry::build`), `Params`, `Output`, `available()`, `examples()` (`Example::ok` / `Example::err`), `run()`.
2. Add it to the group's `all()`; the groups are joined in `crates/emblem-engine/src/cmds/mod.rs` `all()`. The app builds the registry in `apps/emblem/src/main.rs`.
3. Add a row to `EXPECTED` in `crates/emblem-engine/tests/cmds.rs` (id and surfaces), and tests (with the fake engine from `emblem-testkit`).
4. On the script surface: a line in `HELP` in `apps/emblem-bench/src/main.rs` (the `commands-complete` gate checks it, and that every example passes `check_params` in `crates/emblem-engine/src/spec.rs`).
5. A key: `crates/emblem-blueprint/src/keymap.rs` (`impl Default for Keymap`; `key_if`/`with_if` for flag-gated keys).
6. A menu row: `apps/emblem/src/menu.rs` (`menus_for`, helpers `command`, `bound`, `run_with`) and the snapshot `TODAYS_MENUS` in the same file.
7. If it needs the web engine: an `Effect` (below).

Small example commit: `cfa05f3` (`space.setAccent`). Bigger one: `ec13e89` (Duplicate Tab and friends: engine, keymap, menu, effect, fake, web-wk).

### Add a setting or a feature flag (R6)

- A setting: `crates/emblem-blueprint/src/settings.rs` (`Settings`, its `Default`, `Settings::fields()`); metadata types in `fields.rs` (`FieldMeta`, `Section`).
- A flag: `crates/emblem-blueprint/src/flags.rs` (`Flags`, `Flags::all()`, `Flags::fields()`), **default `false`**. The `commands-complete` gate fails if a flag is on by default or missing from Settings.
- The Settings page draws itself from the field lists: `apps/emblem/src/ui/pages/settings.rs`.
- Gate the feature: in the command's `available()`/`run` (for example `s.settings.flags.web_inspector` in `cmds/page_tools.rs`), keys with `key_if`/`with_if` (`KeyBinding::is_active`), menus through `MenuModel` in `menu.rs`.

### Add a menu item

`apps/emblem/src/menu.rs`: `menus_for(&MenuModel)` builds the bar; `MenuModel` holds the state the bar shows (flags, spaces, profiles), and the bar is rebuilt only when the model changes (one item, Add This Page / Edit Bookmark…, is renamed in place: `Change::PageWords`). Update `TODAYS_MENUS`. Lists built from state (Recently Visited, Recently Closed, bookmarks) are lazy native submenus: `apps/emblem/src/menu_lists.rs` and `crates/emblem-sys-mac/src/lazy_menu.rs`. An item whose action has no listener is greyed (test `every_menu_action_has_a_handler_or_gpui_would_grey_it`).

### Add an `Effect`

1. The variant: `enum Effect` in `crates/emblem-engine/src/effects.rs`.
2. The engine hands it to the port: `Engine::run_effect` (`crates/emblem-engine/src/engine.rs`) calls `WebEngine::apply` (`crates/emblem-engine/src/ports.rs`).
3. macOS: the arm in `impl WebEngine for WkEngine` in `crates/emblem-web-wk/src/lib.rs`.
4. The fake: `crates/emblem-testkit/src/fake_web.rs` (`apply`), so engine tests see it.
5. App-side effects (timers, focus, icons, open external, copy, updates, profile switch, save path, share, vault): `AppWeb::apply` in `apps/emblem/src/wiring.rs` keeps them in `Owed`; `App::settle` in `apps/emblem/src/app.rs` acts on them.
6. Windows (once P7 lands): the arm in `emblem-web-wv2`, which has no `_ =>` arm on purpose; an effect Windows cannot do returns `WebError::new("unsupported on Windows: <Variant>")`.

### Add a store record (L3, R4)

- Tables: `crates/emblem-store/src/tables.rs` (redb `TableDefinition`s).
- The record: `enum Record` and `Persisted<T>` in `crates/emblem-store/src/persisted.rs`. `Persisted::from_event` refuses events with `Persistence::Never` (private tabs), so a private record cannot be written.
- The engine hands records over through `Host::persist` (`ports.rs`); the debounced writer is `crates/emblem-store/src/writer.rs`; transactions `tx.rs` (`ProfileTx`).
- The format stamp `PROFILE_FORMAT` (`crates/emblem-store/src/lib.rs`) is 1 and there are no migrations yet: a new table is fine; a changed record shape needs an ADR and a migration plan.

### Add an internal page (`emblem://...`)

- The page id: `InternalPage` in `crates/emblem-domain/src/internal.rs` (`from_url`).
- Opened by `page.open {"page": ...}` in `crates/emblem-engine/src/cmds/internal.rs`.
- Drawn by GPUI (no web view, no memory cost at idle): `apps/emblem/src/ui/pages/<name>.rs`, routed in `apps/emblem/src/ui/pages/mod.rs` (`view_for`). Existing: history, bookmarks, downloads, settings, hidden, passwords, newtab.

### Add a GPUI overlay above the page

A web page is a native view above GPUI's drawing, so anything that must cover the page is a separate child window: `Overlay<V>` in `crates/emblem-sys-mac/src/overlay.rs` (`open`, `show_at`, `make_key`). Users: `apps/emblem/src/ui/offer_list.rs`, `ui/save_prompt.rs`, `ui/switcher.rs`, the suggestions and the peek panel (`ui/window.rs`, `ui/suggestions.rs`, `ui/peek_panel.rs`). Place it from the page slot's bounds; never make it a flex child of the card (that resizes the page, which a page can observe).

## 3. Where `unsafe` may live (R8, ADR-002)

Only `crates/emblem-sys-mac` and `crates/emblem-web-wk` (`unsafe_code = "deny"` with a module-level allow); everywhere else `forbid`. The `unsafe` gate (`xtask/src/unsafe_gate.rs`, `UNSAFE_ALLOWED`, `GUARDS`) checks the allow-list, a `// SAFETY:` line directly above each `unsafe`, that every `extern fn` and `RcBlock::new` closure starts with the trampoline guard (`crates/emblem-sys-mac/src/trampoline.rs` `guard`, `crates/emblem-web-wk/src/wk.rs` `guard`), and the lint tables. Windows adds `emblem-sys-win` and `emblem-web-wv2` after ADR-007 and the W0-G gate patch.

## 4. Port seams: what another platform must provide

| Seam | Defined in | macOS implementation | A Windows / Linux implementation must |
|---|---|---|---|
| `WebEngine` (+ `Capabilities`, `WebEvent`) | `crates/emblem-engine/src/ports.rs` | `WkEngine`, `crates/emblem-web-wk/src/lib.rs` (`impl WebEngine for WkEngine`) | create/destroy views, apply every `Effect` (explicit arms), report `WebEvent`s, return a full `Capabilities` literal; Windows: `emblem-web-wv2` over WebView2, Linux: `emblem-web-wpe` |
| Native view hosting | (no trait) `HostView` in `crates/emblem-sys-mac/src/host_view.rs`; the app's `Pages` trait in `apps/emblem/src/ui/page_slot.rs` | NSView child of the GPUI window | place/hide/remove a child surface in the GPUI window, page clicks and focus; Windows: child `HWND` (P7 c1); Linux: a texture drawn by GPUI (P8) |
| Overlays | (no trait) `Overlay<V>`, `crates/emblem-sys-mac/src/overlay.rs` | AppKit child window | an owned pop-up window that follows the main window (P7 c2) |
| `VaultStore` | `crates/emblem-engine/src/ports.rs` | `KeychainStore`, `apps/emblem/src/vault/backend.rs`, over `crates/emblem-sys-mac/src/keychain.rs` and `keychain_file.rs` (test worlds) | add-only saves, read, list, remove; a separate store per test world, never the system store (R9); Windows: Credential Manager, test worlds a DPAPI file |
| `Authenticator` | `ports.rs` | `MacAuth` (`vault/backend.rs`) over `crates/emblem-sys-mac/src/auth.rs` (Touch ID or password) | Windows Hello or the account password; `EMBLEM_TEST_AUTH` in test worlds |
| `SecretBoard` | `ports.rs` | `MacBoard` (`vault/backend.rs`) over `crates/emblem-sys-mac/src/pasteboard.rs` | copy a secret marked concealed/transient, clear it after 90 s if unchanged; a named board per test world |
| `ForeignVault` (import) | `apps/emblem/src/vault/backend.rs` | `SearchItems` over `crates/emblem-sys-mac/src/search_import.rs` | optional per platform |
| Trash | (function) `crates/emblem-sys-mac/src/trash.rs` `recycle` | Finder trash | recycle bin (`IFileOperation`) |
| Panels, share | (functions) `crates/emblem-sys-mac/src/panels.rs`, `share.rs` | NSSavePanel/NSOpenPanel, NSSharingServicePicker | GPUI prompts; Windows share UI |
| Memory pressure | (function) `crates/emblem-sys-mac/src/pressure.rs` `subscribe` | dispatch source | warning/critical notifications to the main queue |
| Script socket | server `apps/emblem/src/script.rs` (`Server`, `Router`, `allowed`); path rule `crates/emblem-store/src/socket.rs` | Unix socket, `getpeereid` peer check, mode 0700 | Windows: named pipe with a user-only DACL and a token file (P7 b2, b3); clients in `apps/emblem-bench`, `apps/emblem-mcp` |
| Updater installer | `Checks` (`crates/emblem-sys-mac/src/staged.rs`), `Ops` (`crates/emblem-sys-mac/src/relaunch.rs`); flow in `apps/emblem/src/updater.rs`; unpack `crates/emblem-sys-mac/src/unpack.rs`; archive rules `crates/emblem-domain/src/update/` | verify the staged app, atomic swap at launch, relaunch, quarantine removal | the platform's archive layout (P7 b8), a swap that works with a running exe, Mark-of-the-Web removal (P7 c9) |
| `Host` | `ports.rs` | `AppHost`, `apps/emblem/src/wiring.rs` | portable (no change) |
| `Clock`, `Stopwatch` | `crates/emblem-primitives/src/clock.rs`, `ports.rs` | `SystemClock`, `InstantStopwatch` in `wiring.rs` | portable |
| Process stats (bench) | `ProcSource`, `xtask/src/bench/measure.rs` over `crates/emblem-sys-mac/src/proc.rs` | `phys_footprint`, WebContent children | a gate patch with the platform's own (P7 b10) |
| Network | `crates/emblem-net` (`purpose.rs`, `fetch.rs`) | `ureq` + system TLS | portable; one Unix file mode to gate (P7 a2) |

## 5. What is macOS-only today

From the P7 audit (`docs/plans/2026-11-24-emblem-p7-windows-plan.md`, Part 1):

- Whole crates: `crates/emblem-sys-mac`, `crates/emblem-web-wk`.
- `apps/emblem` (links the Mac crates and `nix`; names the Mac layer in about 30 files: the facade `apps/emblem/src/platform.rs` is P7 b7), `apps/emblem-bench` and `apps/emblem-mcp` (Unix sockets).
- `crates/emblem-store/src/socket.rs` (Unix folder owner/mode check), `crates/emblem-net/src/fetch.rs` (file mode 0600), a few Unix-only tests.
- `crates/emblem-store/src/lib.rs` `profile_dir` (`Library/Application Support`), `crates/emblem-domain/src/user_agent.rs` (a Safari user agent), `crates/emblem-blueprint/src/keymap.rs` (`cmd-` keys), `crates/emblem-domain/src/update/` (`Emblem.app` layout), `crates/emblem-engine/src/cmds/page_tools.rs` `check_save_path` (Unix paths only).
- `xtask`: `bench`, `bundle`, `sign-setup`, `icon` are macOS tools (`cfg(target_os = "macos")`); `verify` runs on macOS and Windows (W0-G).

## 6. The gates

`cargo xtask verify` runs, in order (`xtask/src/verify.rs`): **layers** (dependency layering and restricted crates, from `cargo metadata`), **never-abort** (no `panic = "abort"`), **purity** (L0-L2 do no I/O; commands touch only `Persisted`/`Record`), **unsafe** (section 3), **tests** (`cargo test --workspace --locked`), **commands-complete** (examples, bench help, flags off and in Settings). `--only <gate>` runs one.

`scripts/ci-local.sh` (and CI, `.github/workflows/ci.yml`, job `check` on `macos-15`) adds `cargo fmt --check`, clippy with `-D warnings`, `cargo deny check licenses bans` and `scripts/notices.sh --check`.

macOS-only today: all of xtask (it depends on `emblem-sys-mac`), so `verify` itself; the `tests` gate also runs the Mac crates' tests. The portable parts are `layers`, `never-abort`, `purity`, `unsafe`, `commands-complete` (they read metadata and text). The live suites (`cargo test -p emblem-web-wk --test wk -- --ignored`, the sys-mac window and vault suites) and `cargo xtask bench` need a drawn macOS session.

## 7. Find a feature's code from the parity table

`docs/emblem/search-menu-parity.md` lists every menu item with the Emblem command that runs it (for example `page.print`, `tab.stopSound`). From a command id:

1. `git grep -n '"page.print"' crates/emblem-engine/src/cmds/` finds the command (its `ID` const) and so its group file.
2. Its `run()` shows the events and the `Effect` it returns; `git grep -n 'Effect::Print' crates/emblem-web-wk/src/` finds the macOS side, `apps/emblem/src/wiring.rs` the app side.
3. `apps/emblem/src/menu.rs` has the menu row, `crates/emblem-blueprint/src/keymap.rs` the key, `crates/emblem-engine/tests/` the tests.
4. The devlog entry that landed it: `git log --oneline -S'page.print' -- log/devlog/`.
