# Emblem P0–P2 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Prove GPUI can host WebKit pages (P0), stand up the repo with the owner's gates (P1), and ship a first slice (tabs, sleep, session, the field, Shield, private tabs) that passes the memory demo as an automated test (P2).

**Architecture:** Layered crates (L0 primitives → L1 blueprint → L2 domain, all pure; L3 store; L4 command engine; L5 web engine, sys and net adapters) with one command registry. Every user, script and timer action is `Engine::execute`. Commands are pure: they return events (applied to state, persisted by a debounced writer) and effects (run through ports). GPUI draws the window; each page is a `WKWebView` hosted as a native child view.

**Tech Stack:** Rust 1.99.0 (edition 2024), GPUI (Zed, git-pinned), `objc2` / `objc2-app-kit` / `objc2-web-kit` / `objc2-foundation`, `redb`, `url`, `psl`, `serde` / `serde_json`, `schemars`, `thiserror`, `nix` (peer uid), `libproc` (bench).

**Spec:** `docs/emblem/2026-11-06-emblem-design.md` (Accepted 2026-11-06). Functional reference: `docs/emblem/search-port-inventory.md`.

**Port, never depend on:** `~/Developer/experiments/talvyn-ws/repos/talvyn-mesh` (Cargo.toml, clippy.toml, rust-toolchain.toml, xtask/src/{main,verify,layers,purity,commands_complete}.rs, crates/mesh-engine/src/{command,spec,registry,ctx,engine}.rs, scripts/ci-local.sh, scripts/git-hooks/pre-push, AGENTS.md, log/devlog/) and `.claude/skills/talvyn-architecture-baseline/reference-map.md`. Search (`repos/Search`) is read as a spec only: never built, edited or pushed.

## Global Constraints

- Toolchain `channel = "1.99.0"`, components `rustfmt, clippy`, profile `minimal`. Edition 2024, `resolver = "3"`, `rust-version = "1.99"`.
- Workspace lints (gate file, copied from talvyn-mesh): `unsafe_code = "forbid"`; clippy deny `unwrap_used, expect_used, panic, todo, unimplemented, unreachable, dbg_macro, as_conversions`. Root `clippy.toml` allows unwrap/expect/panic/dbg in tests. Never `panic = "abort"`.
- `unsafe` is allowed only in crates `emblem-sys-mac` and `emblem-web-wk` (ADR-002, R8). Each crate overrides `unsafe_code = "deny"` locally and every `unsafe` block has a `// SAFETY:` line directly above it.
- Restricted dependencies (`verify[layers]`):
  - `redb`: only in `emblem-store`.
  - `gpui`: only in `apps/emblem` and `emblem-sys-mac`.
  - `objc2*`: only in `emblem-sys-mac` and `emblem-web-wk`.
  - `reqwest`, `hyper`, `ureq`, `isahc`, `curl`: only in `emblem-net`. That crate isn't created until P3; `xtask` is exempt.
  - `tokio`: nowhere in L0–L3.
- Purity (`verify[purity]`): L0–L2 crates use no `std::fs`, `std::net`, `std::process`, `std::thread`, `std::time::SystemTime`/`Instant`, no `tokio`, `redb`, `gpui`, `objc2`.
- Command ids are `<entity>.<verb>`: one dot, camelCase verb, no underscore (`tab.new`, `tabs.memoryPressure`).
- Profile folders: `~/Library/Application Support/Emblem/` for the real world, `~/Library/Application Support/Emblem (<world>)/` otherwise. A world name is 1–32 chars of `[a-z0-9-]`. A debug build without `--world` runs as world `dev` (R9).
- Script socket: `<profile folder>/script.sock`, mode `0600`, peer uid must equal ours. On the real world it's refused unless `Settings.script_socket == true`.
- Lifecycle defaults: `sleep_after_ms = 900_000` (15 min); pressure warning → `300_000`; pressure critical → `0`.
- Session writes: debounce `1_000` ms; flush on quit.
- Budgets (blueprint `Budgets`, checked by `xtask bench`): `own_process_mb = 60` (50 restored tabs), `idle_cpu_percent = 0` (measured < 0.5 over 30 s), `cold_start_ms = 200`, `new_tab_ms = 10`, `app_size_mb = 20`.
- User agent: `applicationNameForUserAgent = "Version/<major>.<minor> Safari/605.1.15"`, with `<major>.<minor>` read from `/Applications/Safari.app/Contents/Info.plist` `CFBundleShortVersionString`. Fallback is `"Version/26.0 Safari/605.1.15"`.
- Env var prefix `EMBLEM_`. Bundle id `app.emblem.Emblem`. Test worlds use bundle id `app.emblem.Emblem` too, separated by folder and data-store UUIDs (R9).

## Plan-level decisions (the owner may veto)

1. **P0 lives in `spikes/p0-host/`,** a standalone Cargo project outside the workspace. It's kept as reference, not built by CI.
2. **GPUI** is a git dependency on `https://github.com/zed-industries/zed`, pinned by `rev`. P0 picks the newest `main` commit that builds on this Mac and records it in the devlog. The fallback, if a hook we need is missing, is GPUI Kit's `gpui-pre` (an ADR, not a silent swap).
3. **Commands are synchronous** (no async, unlike Mesh). A command that needs a page answer (`page.text`, `tab.wait`) returns `Outcome::Pending(ReplyId)`, and the engine resolves it when the web engine event arrives or a timer fires.
4. **`emblem-mcp` and `emblem-net` wait for P3.** P2 has no feature that needs them; the R2 gate exists from P1 as a restricted-dependency rule.
5. **Favicons wait for P3** (they need `emblem-net`). P2 tabs show the site's first letter.
6. **Of the adapter checklist** (design §3), P2 ships: UA, element full screen, alert/confirm/prompt through sheets, and crash recovery. The pop-up gesture ledger, held background dialogs and bfcache scroll are P3.
7. **Default search engine: DuckDuckGo.**
8. **Shield's curated list** is written fresh into `crates/emblem-domain/data/shield.txt` (one domain per line, `##selector` for cosmetic rules), checked against Search's list for coverage. THIRD_PARTY_NOTICES covers the MIT source.
9. **The memory demo has two forms.** `cargo xtask bench demo-local` uses local fixture pages, is deterministic and runs on any Mac or CI. `cargo xtask bench demo` uses the real 50-site list and compares with Safari and Search on the owner's Mac.
10. **No remote yet.** `.github/workflows/ci.yml` is written now but runs only once the owner adds a remote; `scripts/ci-local.sh` and the pre-push hook are the gate until then.

## Review Focus

1. **A corrupt or newer-version session file at launch.** The app must open with one blank tab and rename the bad file to `session.unreadable-<millis>.json`, never crash or overwrite it. Test: Task 10 `store_quarantines_unreadable_record`; Task 7 `session_rejects_newer_version`.
2. **Field input at the edges:** `localhost:3000`, `192.168.1.1`, `foo.local`, `what is rust?`, `rust.rs`, `a.b`, `http://user:pass@host`, IDN like `bücher.de`, a lone `?`. Each is a sensible Go or Search, and credentials are never shown. Test: Task 8 `interpret_edge_table`.
3. **Launching a second copy with the same world.** The second must not open the store; it brings the first to the front and exits. Test: Task 10 `second_open_is_locked`; Task 17 step on `StoreError::Locked`.
4. **Quitting inside the debounce window.** The last change must still be on disk. Test: Task 10 `writer_flushes_on_shutdown`.
5. **Clock jumps (laptop asleep overnight).** On wake every background tab may sleep, but the on-screen tab never does, and nothing panics on a backwards clock. Test: Task 6 `clock_jump_keeps_active_awake` and `clock_backwards_is_noop`.

---

## File structure (end of P2)

```text
repos/emblem/
  Cargo.toml  rust-toolchain.toml  clippy.toml  deny.toml  .gitignore  .gitattributes
  AGENTS.md  README.md  THIRD_PARTY_NOTICES.md  CODEOWNERS
  docs/decisions/ADR-001-emblem-design.md  ADR-002-unsafe-crates.md  ADR-003-store-redb.md
  log/devlog/YYYY-MM-DD-<slug>.md
  scripts/ci-local.sh  scripts/git-hooks/pre-push  .github/workflows/ci.yml
  spikes/p0-host/                      standalone P0 spike
  crates/
    emblem-primitives/src/{lib,ids,url,error,clock,world}.rs
    emblem-blueprint/src/{lib,settings,flags,budgets,keymap}.rs
    emblem-domain/src/{lib,events,state,tabs/{mod,strip,lifecycle},session,address/{mod,interpret,rank,fuzzy},history,shield/{mod,list,ir,webkit},clean_link,site_identity,user_agent}.rs
    emblem-domain/data/shield.txt
    emblem-store/src/{lib,tx,persisted,writer,tables,quarantine}.rs
    emblem-engine/src/{lib,command,spec,registry,ctx,engine,effects,ports,reply,error}.rs
    emblem-engine/src/cmds/{mod,tab,tabs,field,shield,page,window}.rs
    emblem-testkit/src/{lib,fake_web,fake_clock,fake_host,panic_cmd}.rs
    emblem-sys-mac/src/{lib,trampoline,host_view,overlay,menu,pressure,proc,safari}.rs
    emblem-web-wk/src/{lib,view,config,delegates,rules,snapshot,spi,eval}.rs
  apps/
    emblem/src/{main,app,world_args,wiring,timers,script}.rs  apps/emblem/src/ui/{window,tab_row,field,suggestions,page_slot,theme}.rs
    emblem-bench/src/main.rs
  xtask/src/{main,verify,layers,purity,unsafe_gate,commands_complete,bench/{mod,measure,fixtures,demo_local,demo}}.rs
  xtask/fixtures/{page-a,page-b,ad-host,form}.html  xtask/fixtures/sites-50.txt
```

---

## P0: Spike

### Task 0: GPUI window hosting a WKWebView, with an overlay and shortcuts

**Files:**
- Create: `spikes/p0-host/Cargo.toml`, `spikes/p0-host/src/main.rs`
- Create: `log/devlog/2026-11-06-p0-spike.md`

**Interfaces:**
- Consumes: nothing.
- Produces: a recorded GPUI `rev`, and three proven techniques that Task 15 ports:
  1. getting the `NSWindow` / content `NSView` from a GPUI `Window` (via `raw-window-handle`);
  2. adding a `WKWebView` subview at a GPUI element's bounds, re-placed on every layout (flipped y);
  3. a borderless `NSPanel` added as a child window above the content, following moves and resizes.

  Plus `⌘L` delivered through an `NSMenu` key equivalent while the web view is first responder.

- [ ] **Step 1:** `cargo new spikes/p0-host` (not a workspace member; the root `Cargo.toml` from Task 1 lists `exclude = ["spikes/*"]`). Add `gpui = { git = "https://github.com/zed-industries/zed", rev = "<newest main>" }` plus the `objc2` crates. Build. If the build fails, try the previous few `main` commits; record the first one that builds.
- [ ] **Step 2:** Window with a GPUI text field (top 40 pt) and an empty `div` filling the rest. On every frame, read that div's bounds and set a `WKWebView` frame to match. Load `https://example.com`.
- [ ] **Step 3:** A 300×200 borderless `NSPanel`, `addChildWindow:ordered:NSWindowAbove`, positioned 10 pt below the field, drawing a coloured rect. Move and resize the window; the panel must follow.
- [ ] **Step 4:** An `NSMenu` item "Focus Field" with key equivalent `⌘L` that focuses the GPUI field. Click into the page, press `⌘L`: the field gets focus. Type in the field, press Tab or click the page: the page gets keys.
- [ ] **Step 5: Measure.** Run `footprint $(pgrep -n p0-host)` with one page loaded and with ten pages (ten views, nine hidden). Record the app's own footprint.
- [ ] **Step 6:** Write the devlog with the GPUI rev, each check's pass or fail, the numbers, and any GPUI hook that was missing. **Stop and report to the owner if any of steps 2–4 fail;** the design's "Pages inside a GPUI window" depends on them.
- [ ] **Step 7: Commit:** `git add spikes log && git commit -m "spike(p0): GPUI hosts WKWebView with overlay and menu shortcuts"`

---

## P1: Foundation

### Task 1: Scaffold

**Files:**
- Create: `Cargo.toml` (workspace, lints, profiles, `exclude = ["spikes/*"]`), `rust-toolchain.toml`, `clippy.toml`, `deny.toml`, `.gitignore` (`/target`, `*.profraw`), `.gitattributes` (`* text=auto eol=lf`)
- Create: `AGENTS.md` (60 lines or fewer, Mesh's shape: agent loop, crate map, golden rules R1–R9 as one line each, never edit gate files)
- Create: `docs/decisions/ADR-001-emblem-design.md` (verbatim copy of the design), `ADR-002-unsafe-crates.md` (R8: what `forbid` protects, the two crates, SAFETY lines, the trampoline rule from R5), `ADR-003-store-redb.md` (redb over SQLite: pure Rust, single file, `compact()` after clears)
- Create: `THIRD_PARTY_NOTICES.md` (Search's MIT notice, Office Commun copyright, plus a generated section marker for Task 3)
- Create: `README.md` (what Emblem is, build and test commands), `log/devlog/2026-11-06-bootstrap.md`
- Create: empty member crates with `lib.rs` and the doc comment for their layer: `emblem-primitives`, `emblem-blueprint`, `emblem-domain`, `emblem-store`, `emblem-engine`, `emblem-testkit`, `emblem-sys-mac`, `emblem-web-wk`, `apps/emblem` (bin), `apps/emblem-bench` (bin), `xtask` (bin)

**Interfaces:**
- Produces: a workspace in which `cargo build --workspace` succeeds, and the `[workspace.dependencies]` table every later task adds to.

- [ ] **Step 1:** Write the files above. Lint tables are copied from talvyn-mesh's `Cargo.toml` (Global Constraints). `emblem-sys-mac` and `emblem-web-wk` each set `[lints.rust] unsafe_code = "deny"` and inherit the clippy table.
- [ ] **Step 2:** Run `cargo build --workspace && cargo clippy --workspace --all-targets -- -D warnings`. Expected: both succeed with no warnings.
- [ ] **Step 3:** From the workspace root, `heli target set emblem` (already registered as `emblem`). Expected: `heli target show` reports `emblem`.
- [ ] **Step 4: Commit:** `git add -A && git commit -m "chore: scaffold Emblem workspace, ADR-001..003, AGENTS.md"`

### Task 2: `cargo xtask verify` (layers, purity, unsafe, tests; commands-complete skipped)

**Files:**
- Create: `xtask/src/main.rs` (port Mesh's argument parsing, `slashes`, `display_rel`), `xtask/src/verify.rs` (gate table: `layers`, `purity`, `unsafe`, `tests`, `commands-complete`), `xtask/src/layers.rs`, `xtask/src/purity.rs`, `xtask/src/unsafe_gate.rs`, `xtask/src/commands_complete.rs` (prints `skipped: until Task 12`)
- Test: unit tests inside each gate module

**Interfaces:**
- Produces:
  - `layers::TABLE: &[(&str, Class)]` with `Class::{Layer(u8), Testkit, Binary, Tooling}`:
    - L0 `emblem-primitives`; L1 `emblem-blueprint`; L2 `emblem-domain`; L3 `emblem-store`; L4 `emblem-engine`;
    - L5 `emblem-sys-mac`, `emblem-web-wk`;
    - Testkit `emblem-testkit`; Binary `emblem`, `emblem-bench`; Tooling `xtask`.
  - `layers::RESTRICTED: &[(&str /*dep*/, &[&str] /*allowed crates*/, &str /*reason*/)]`, taken from the Global Constraints.
  - `layers::check(model: &Model) -> Vec<Violation>`. One extra rule: L5 crates never depend on each other.
  - `purity::check(files: &[(PathBuf, String)]) -> Vec<Violation>`: token scan for the Global Constraints' forbidden paths in L0–L2 sources.
  - `unsafe_gate::check(crates: &[CrateSrc]) -> Vec<Violation>` with three rules:
    - `unsafe` only in the allowed crates;
    - every `unsafe {` / `unsafe fn` / `unsafe impl` has `// SAFETY:` on the line above;
    - every `extern "C" fn` and every `block2::RcBlock::new(` closure body starts with `trampoline::guard(` (in `emblem-sys-mac`) or `wk::guard(` (in `emblem-web-wk`).

- [ ] **Step 1: Write failing tests** (ported from Mesh's style, on in-memory models):
  - `layers_rejects_upward_dep` (domain → store);
  - `layers_rejects_l5_sibling_dep` (web-wk → sys-mac);
  - `layers_rejects_redb_outside_store`;
  - `layers_rejects_gpui_in_engine`;
  - `layers_rejects_reqwest_anywhere` (until emblem-net exists);
  - `purity_flags_std_fs_in_domain`;
  - `purity_allows_std_collections`;
  - `unsafe_rejects_in_engine`;
  - `unsafe_requires_safety_comment`;
  - `unsafe_requires_trampoline_in_extern_c`.
- [ ] **Step 2:** Run `cargo test -p xtask`. Expected: FAIL (functions missing).
- [ ] **Step 3:** Implement the gate functions and `from_metadata` (`cargo metadata --format-version 1 --no-deps`), `verify` running gates in table order and exiting 1 on any violation. The `tests` gate runs `cargo test --workspace`.
- [ ] **Step 4:** Run `cargo test -p xtask && cargo xtask verify`. Expected: tests PASS; verify prints `layers ok`, `purity ok`, `unsafe ok`, `tests ok`, `commands-complete skipped: until Task 12`.
- [ ] **Step 5: Commit:** `git commit -am "feat(xtask): verify gates layers, purity, unsafe, tests"`

### Task 3: CI, hooks, licence check

**Files:**
- Create: `scripts/ci-local.sh` (`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask verify`, `cargo deny check licenses bans`), `scripts/git-hooks/pre-push` (runs `ci-local.sh`), `.github/workflows/ci.yml` (job `check` on `macos-15`, job `ci-ok` needing `check`), `CODEOWNERS` (owner on `xtask/**`, `Cargo.toml`, `clippy.toml`, `deny.toml`, `.github/**`, `scripts/**`, `docs/decisions/**`)
- Modify: `deny.toml` (allow MIT, Apache-2.0, BSD-2/3, ISC, Unicode-3.0, Zlib, MPL-2.0; deny GPL-*/AGPL-*), `THIRD_PARTY_NOTICES.md` (generated section from `cargo deny list -f tsv`)

- [ ] **Step 1:** Write the files. `git config core.hooksPath scripts/git-hooks`.
- [ ] **Step 2:** Run `scripts/ci-local.sh`. Expected: exits 0.
- [ ] **Step 3:** Add a throwaway `as` cast in `emblem-primitives`, run `scripts/ci-local.sh`, and expect exit 1 from clippy. Remove the cast.
- [ ] **Step 4: Commit:** `git commit -am "ci: local CI script, pre-push hook, workflow, CODEOWNERS, licence check"`

### Task 4: `emblem-primitives`

**Files:**
- Create: `crates/emblem-primitives/src/{ids,url,error,clock,world}.rs`
- Test: in-module `#[cfg(test)]`

**Interfaces:**
- Produces:
  - Ids: `TabId(u64)`, `WindowId(u64)`, `SurfaceId(u64)`, `ReplyId(u64)`, all `Copy + Eq + Hash + Ord + Serialize + Deserialize + JsonSchema`. `IdGen::next_tab(&mut self) -> TabId` (and the same for each id), starting at 1.
  - `SiteUrl`, a wrapper over `url::Url`:
    - `SiteUrl::parse(&str) -> Result<SiteUrl, UrlError>`, accepting `http`, `https`, `about`, `file`;
    - `as_str()`;
    - `display_without_credentials() -> String`;
    - `host_str() -> Option<&str>`.
  - `ErrorCode` enum: `BadParams, NotFound, SurfaceDenied, GestureRequired, Unavailable, Locked, Store, WebEngine, Internal`. `as_str()` returns kebab-case.
  - `Millis(u64)` (monotonic) and `trait Clock { fn now(&self) -> Millis; }`.
  - `DisabledReason { code: ErrorCode, message: &'static str }`.
  - `World`:
    - `enum World { Real, Named(String) }`;
    - `World::parse(&str) -> Result<World, WorldError>` (Global Constraints rule);
    - `World::folder_name(&self) -> String` returns `"Emblem"` or `"Emblem (<name>)"`;
    - `World::is_test(&self) -> bool`.

- [ ] **Step 1: Write failing tests:**
  - `world_folder_names`: `Real` → `"Emblem"`, `Named("t1")` → `"Emblem (t1)"`;
  - `world_rejects_bad_names`: `""`, `"Upper"`, `"a b"`, `"x/y"`, 33 chars;
  - `url_hides_credentials`: `http://u:p@h.com/x` → `http://h.com/x`;
  - `url_rejects_javascript_scheme`;
  - `ids_are_monotonic`.
- [ ] **Step 2:** Run `cargo test -p emblem-primitives`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p emblem-primitives && cargo xtask verify`. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(primitives): ids, SiteUrl, ErrorCode, Clock, World"`

### Task 5: `emblem-blueprint`

**Files:**
- Create: `crates/emblem-blueprint/src/{settings,flags,budgets,keymap}.rs`

**Interfaces:**
- Consumes: `emblem-primitives`.
- Produces:
  - `Settings`, a `Serialize + Deserialize` struct with `#[serde(default)]` on every field:
    - `tabs_position: TabsPosition::{Top, Left}`, default `Top`;
    - `sleep_after_ms: u64 = 900_000`;
    - `pressure_warning_ms: u64 = 300_000`;
    - `shield: bool = true`;
    - `shield_paused_hosts: BTreeSet<String>`;
    - `search_engine: SearchEngine::{DuckDuckGo, Google, Bing, Kagi, Brave, Ecosia, Startpage}`, default `DuckDuckGo`;
    - `script_socket: bool = false`;
    - `keep_awake_hosts: BTreeSet<String>`.
  - `SearchEngine::query_url(&self, q: &str) -> String`.
  - `Flags`: one `bool` per add-on (`search_suggest`, `bookmarks_bar`, `easylist`, `lite_tabs`), every one `false`.
  - `Flags::all() -> &'static [(&'static str, fn(&Flags) -> bool)]`, used by the commands-complete gate.
  - `Budgets` with the Global Constraints numbers, as `const DEFAULT: Budgets`.
  - `Keymap::default() -> Vec<(&'static str /*command id*/, &'static str /*accelerator*/)>`:
    - `tab.new` `cmd-t`, `tab.close` `cmd-w`, `tab.reopen` `cmd-shift-t`;
    - `field.focus` `cmd-l`, `tab.newPrivate` `cmd-shift-n`;
    - `tab.selectIndex` `cmd-1`…`cmd-9`;
    - `tab.selectNext` `ctrl-tab`, `tab.selectPrev` `ctrl-shift-tab`;
    - `tab.reload` `cmd-r`, `tab.back` `cmd-[`, `tab.forward` `cmd-]`;
    - `window.toggleTabsPosition` `cmd-shift-s`.

- [ ] **Step 1: Write failing tests:**
  - `defaults_match_design`: asserts every number above;
  - `unknown_fields_are_ignored`: deserialize `{"future":1}` works;
  - `every_flag_defaults_off`;
  - `query_url_encodes`: `"a b&c"` → `https://duckduckgo.com/?q=a+b%26c`.
- [ ] **Step 2:** Run `cargo test -p emblem-blueprint`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the tests again. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(blueprint): settings, flags, budgets, keymap defaults"`

---

## P2: First slice (domain → store → engine → adapters → app → demo)

The design's P1 app items (one window, the field, the script socket) land in Tasks 17–18, after the domain and engine they render. P1's "done when" (`emblem-bench --world test open/wait/text`) is checked at Task 18 Step 4.

### Task 6: Domain: tab strip and lifecycle (R1)

**Files:**
- Create: `crates/emblem-domain/src/tabs/{mod,strip,lifecycle}.rs`, `crates/emblem-domain/src/{events,state}.rs`

**Interfaces:**
- Consumes: primitives, blueprint.
- Produces:
  - `Tab`:
    - fields `{ id: TabId, url: Option<SiteUrl>, title: String, pinned: bool, origin: TabOrigin::{User, Bench}, private: bool, life: Life, surface: Option<SurfaceId>, last_used: Millis, hold: Hold }`;
    - `Life::{Record, Active, Background, Sleeping, Crashed { auto_reloaded: bool }}`;
    - `Hold { audio: bool, form_dirty: bool, keep_awake: bool }`;
    - `Tab::persistence(&self) -> Persistence` returns `Never` when `private || origin == Bench`, else `Always`.
  - `Strip`:
    - `{ tabs: Vec<Tab>, selected: Option<TabId>, closed: Vec<Tab> /*cap 20*/ }`;
    - methods: `insert_after_selected`, `close(TabId) -> Option<Tab>`, `reopen() -> Option<TabId>`, `move_to(TabId, usize)`, `pin(TabId)` (pinned tabs stay first), `select(TabId)`, `select_index(u8)` (9 means last), `select_next`/`select_prev` (wrapping).
  - `lifecycle::tick(strip: &Strip, now: Millis, s: &Settings, pressure: Pressure) -> Vec<Transition>`:
    - `Pressure::{Normal, Warning, Critical}`;
    - `Transition::{Sleep(TabId), Wake(TabId)}`.
    Rules:
    - the selected tab is never put to sleep;
    - a tab with any `hold` set, or whose host is in `keep_awake_hosts`, is never put to sleep;
    - a `Background` tab sleeps once `now - last_used >= threshold`, where threshold is `sleep_after_ms`, `pressure_warning_ms` (Warning), or `0` (Critical);
    - `now < last_used` (clock went backwards) means no transition.
  - `lifecycle::on_select(prev: Option<&Tab>, next: &Tab) -> Vec<Transition>`: next → `Wake` if it is `Record`, `Sleeping` or `Crashed`.
  - `events::Event`:
    - `TabOpened(Tab)`, `TabClosed(TabId)`, `TabSelected(TabId)`, `TabMoved{id,to}`, `TabPinned{id,pinned}`;
    - `TabNavigated{id,url}`, `TabTitle{id,title}`, `TabLife{id,life}`, `TabHold{id,hold}`;
    - `Visited{url,title,at}`, `ShieldPaused{host,paused}`, `SettingsChanged(Settings)`.
  - `Event::persistence(&self, state: &BrowserState) -> Persistence`.
  - `state::BrowserState { strip: Strip, settings: Settings, ids: IdGen, pressure: Pressure }`, with `BrowserState::apply(&mut self, e: &Event)`.

- [ ] **Step 1: Write failing tests:**
  - `fifty_restored_tabs_one_active`: restore 50 `Record` tabs, select index 0, so exactly one tab is `Active` after `on_select`;
  - `background_sleeps_after_15_min`: at 899_999 ms no transition, at 900_000 `Sleep`;
  - `pressure_warning_uses_5_min`;
  - `pressure_critical_sleeps_all_background_now`;
  - `selected_never_sleeps` (includes Critical);
  - `holds_prevent_sleep` (audio, form_dirty, keep_awake host);
  - `clock_jump_keeps_active_awake`: `now = last_used + 8h` sleeps every background tab, active untouched;
  - `clock_backwards_is_noop`;
  - `private_and_bench_tabs_never_persist`;
  - `pins_stay_first_on_move`;
  - `select_index_9_is_last`;
  - `reopen_restores_position`.
- [ ] **Step 2:** Run `cargo test -p emblem-domain tabs`. Expected: FAIL.
- [ ] **Step 3:** Implement. `tick` is a single pass over `strip.tabs`, sorted by `last_used` ascending, so the oldest go first.
- [ ] **Step 4:** Run the tests again plus `cargo xtask verify --only purity`. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(domain): tab strip, lifecycle state machine (R1)"`

### Task 7: Domain: session document

**Files:**
- Create: `crates/emblem-domain/src/session.rs`

**Interfaces:**
- Consumes: Task 6 `Strip`, `Tab`.
- Produces:
  - `SessionDoc { version: u32 /*=1*/, tabs: Vec<SessionTab{url,title,pinned}>, selected: Option<usize> }`.
  - `SessionDoc::capture(strip: &Strip) -> SessionDoc`, which leaves out every tab whose `persistence()` is `Never`.
  - `SessionDoc::restore(self, ids: &mut IdGen, now: Millis) -> Strip`: every tab is `Record`, and the selected tab is the one `on_select` will wake.
  - `SessionDoc::from_json(&[u8]) -> Result<SessionDoc, SessionError::{Unreadable, NewerVersion(u32)}>`.

- [ ] **Step 1: Write failing tests:**
  - `capture_skips_private_and_bench`;
  - `round_trip_keeps_order_pins_selection`;
  - `restore_makes_records`;
  - `session_rejects_newer_version` (`version: 2` → `NewerVersion(2)`);
  - `garbage_is_unreadable`.
- [ ] **Step 2:** Run `cargo test -p emblem-domain session`. Expected: FAIL.
- [ ] **Step 3:** Implement with serde.
- [ ] **Step 4:** Run the tests again. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(domain): session document (capture/restore)"`

### Task 8: Domain: the field (interpret, history, ranking)

**Files:**
- Create: `crates/emblem-domain/src/address/{mod,interpret,rank,fuzzy}.rs`, `crates/emblem-domain/src/history.rs`

**Interfaces:**
- Consumes: primitives, blueprint `SearchEngine`.
- Produces:
  - `interpret(input: &str, engine: SearchEngine) -> Intent`, where `Intent::{Go(SiteUrl), Search{query:String, url:SiteUrl}, Empty}`.
  - `History`:
    - `{ entries: BTreeMap<String /*key*/, Entry{url,title,count:u32,last:Millis}> }`;
    - `record(&mut self, url:&SiteUrl, title:&str, at: Millis)`;
    - `key(url) -> String`: the URL without fragment, scheme kept, query kept (Search counts the query toward identity);
    - capped at 10_000 entries by score (Search caps at 2_000; ours is a [plan call], because redb makes more cheap).
  - `fuzzy::score(query: &[u8], candidate: &[u8]) -> Option<u32>`: case-insensitive subsequence match, forgiving one substitution. `None` means no match.
  - `rank(query:&str, history:&History, open:&[(TabId,&str,&str)], now: Millis) -> Vec<Suggestion>`:
    - `Suggestion::{Url{url,title,inline:bool}, OpenTab{id,title}, Search{query}}`;
    - at most 8;
    - the first is inline-completable only when it's a prefix match on host+path;
    - score = fuzzy score × frequency (`ln(count+1)`) × recency decay (half-life 7 days).

- [ ] **Step 1: Write failing tests:**
  - `interpret_edge_table`, as a table of input → expected:

    | Input | Expected |
    |---|---|
    | `localhost:3000` | Go `http://localhost:3000/` |
    | `192.168.1.1` | Go `http://192.168.1.1/` |
    | `foo.local` | Go `http://foo.local/` |
    | `what is rust?` | Search |
    | `rust.rs` | Go `https://rust.rs/` |
    | `a.b` | Search (not a known suffix, via `psl`) |
    | `http://user:pass@host.com` | Go, and `display_without_credentials` hides `user:pass` |
    | `bücher.de` | Go `https://xn--bcher-kva.de/` |
    | `?` | Search `?` |
    | `  ` | Empty |
    | `file:///tmp/x.html` | Go |
    | `javascript:alert(1)` | Search |

  - `fuzzy_forgives_one_typo` (`gtihub` matches `github.com`);
  - `fuzzy_rejects_unrelated`;
  - `rank_prefers_frequent_recent`;
  - `rank_caps_at_8`;
  - `inline_only_on_prefix`;
  - `history_key_drops_fragment`;
  - `history_caps_10000`.
- [ ] **Step 2:** Run `cargo test -p emblem-domain address history`. Expected: FAIL.
- [ ] **Step 3:** Implement. "Looks like a host" is: it contains no space, and either it has a port, it's an IP literal, it ends in `.local` or `localhost`, or `psl` gives it a known suffix.
- [ ] **Step 4:** Run the tests again. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(domain): field interpret, history, fuzzy ranking"`

### Task 9: Domain: Shield, clean links, site identity, user agent

**Files:**
- Create: `crates/emblem-domain/src/shield/{mod,list,ir,webkit}.rs`, `crates/emblem-domain/data/shield.txt`, `crates/emblem-domain/src/{clean_link,site_identity,user_agent}.rs`

**Interfaces:**
- Produces:
  - `shield::list::parse(text:&str) -> Result<Vec<Rule>, ParseError{line:usize}>`. The line format:
    - `domain.tld` blocks the domain and its subdomains, third-party only;
    - `##selector` is a global cosmetic hide;
    - `host##selector` is a per-site hide;
    - `#` starts a comment.
  - `shield::ir::RuleSet { rules: Vec<Rule>, hash: [u8;32] }`. The hash is a SHA-256 of the canonical text, using `sha2`, which is pure.
  - `shield::webkit::to_content_rules(set:&RuleSet, paused_hosts:&BTreeSet<String>) -> String`. It emits WebKit content-blocker JSON:
    - `block` with `url-filter` `^https?://([^/]+\\.)?<escaped domain>[:/]` and `load-type: ["third-party"]`;
    - `css-display-none` for cosmetic rules;
    - for each paused host, an `ignore-previous-rules` rule with `if-top-url` last.
  - `shield::DEFAULT: &str = include_str!("../../data/shield.txt")`.
  - `clean_link::strip_click_ids(url:&SiteUrl) -> SiteUrl`: removes `gclid, dclid, fbclid, msclkid, twclid, ttclid, li_fat_id, mc_eid, igshid, yclid, gbraid, wbraid`.
  - `site_identity::of(url:&SiteUrl) -> Identity { registrable: String, subdomain: String, secure: bool, punycode: bool }`.
  - `user_agent::application_name(safari_version: Option<&str>) -> String`, following the Global Constraints rule.

- [ ] **Step 1: Write failing tests:**
  - `default_list_parses` (with at least 40 domains);
  - `webkit_json_blocks_subdomains`: deserialize the output and assert the regex matches `https://ads.doubleclick.net/x` but not `https://notdoubleclick.net/`;
  - `paused_host_rule_is_last`;
  - `hash_stable_across_whitespace`;
  - `bad_line_reports_line_number`;
  - `strips_click_ids_keeps_others` (keeps `utm_source`, which only "Copy Clean Link" strips, in P3);
  - `identity_splits_subdomain` (`docs.github.com` → `github.com` + `docs`);
  - `identity_flags_http_and_punycode`;
  - `ua_uses_safari_version`;
  - `ua_fallback`.
- [ ] **Step 2:** Run `cargo test -p emblem-domain shield clean_link site_identity user_agent`. Expected: FAIL.
- [ ] **Step 3:** Implement, and write `shield.txt`. Include the major ad and tracker domains: doubleclick.net, googlesyndication.com, googleadservices.com, adnxs.com, criteo.com, taboola.com, outbrain.com, scorecardresearch.com, amazon-adsystem.com, adsrvr.org, rubiconproject.com, pubmatic.com, openx.net, moatads.com, quantserve.com, … Check it against Search's `Shield.swift:45-75` for coverage.
- [ ] **Step 4:** Run the tests again. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(domain): Shield list and WebKit rules, clean links, site identity, UA"`

### Task 10: `emblem-store` and `emblem-testkit` basics (R4, R9)

**Files:**
- Create: `crates/emblem-store/src/{lib,tx,persisted,writer,tables,quarantine}.rs`, `crates/emblem-testkit/src/{lib,fake_clock}.rs`

**Interfaces:**
- Consumes: domain `Event`, `SessionDoc`, `History`, `Settings`.
- Produces:
  - `Store::open(dir:&Path) -> Result<Store, StoreError::{Locked, Io(String), Corrupt}>`. It opens `<dir>/emblem.redb`; redb's file lock makes the second open fail with `Locked`.
  - `Persisted<T>`, which has no public constructor. It is built only by `Persisted::from_event(e:&Event, state:&BrowserState) -> Option<Persisted<Record>>`, which returns `None` whenever `e.persistence(state) == Never`.
  - `Record::{Session(SessionDoc), Visit{key,entry}, Settings(Settings)}`.
  - `ProfileTx`, `Store::write(&self, f: impl FnOnce(&mut ProfileTx) -> Result<(),StoreError>)`.
  - `Store::load_session() -> Result<Option<SessionDoc>, StoreError>`: an unreadable record is moved to the `quarantine` table under key `session.unreadable-<millis>`, then it returns `Ok(None)`.
  - `Store::load_history() -> History`, `Store::load_settings() -> Settings`.
  - `Store::compact(&mut self)`.
  - `Writer::spawn(store: Store, debounce: Duration) -> WriterHandle`:
    - one background `std::thread`;
    - coalesces `Session` and `Settings` records to the latest;
    - appends visits;
    - writes at most once per `debounce`.
  - `WriterHandle::submit(Persisted<Record>)`; `WriterHandle::shutdown(self) -> Result<(), StoreError>`, which flushes.
  - `profile_dir(home:&Path, world:&World) -> PathBuf` returns `home/Library/Application Support/<folder_name>`.
  - testkit: `FakeClock { now: Cell<u64> }` with `advance(ms)`, implementing `Clock`.

- [ ] **Step 1: Write failing tests:**
  - `second_open_is_locked`;
  - `private_event_has_no_persisted` (a `TabOpened` with `private: true` → `None`);
  - `writer_coalesces_sessions` (submit 100 sessions within 1 s → 1 write, the counter is exposed under `#[cfg(test)]`);
  - `writer_flushes_on_shutdown`;
  - `store_quarantines_unreadable_record`;
  - `profile_dirs_per_world`;
  - `private_urls_never_on_disk`. This one runs a scripted sequence of events (normal and private tabs with marker URLs `https://private-marker-<uuid>.test/`), shuts down, then reads every byte under the temp dir and asserts no private marker appears.
- [ ] **Step 2:** Run `cargo test -p emblem-store`. Expected: FAIL.
- [ ] **Step 3:** Implement. One redb table per record kind (`session`, `visits`, `settings`, `quarantine`); values are JSON bytes.
- [ ] **Step 4:** Run `cargo test -p emblem-store && cargo xtask verify --only layers`. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(store): redb profile store, Persisted<T>, debounced writer (R4, R9)"`

### Task 11: Engine contracts

**Files:**
- Create: `crates/emblem-engine/src/{command,spec,registry,ctx,effects,ports,reply,error}.rs`

**Interfaces:**
- Consumes: domain `BrowserState`, `Event`; primitives.
- Produces (ported from Mesh's `command.rs` and `spec.rs`, made synchronous):
  - `Kind::{Query, Action}`, `Access::{Open, Gesture}`.
  - `Surfaces` bitflags `UI | SCRIPT | INTERNAL`, `Surface::{Ui, Script, Internal}`.
  - `UserGesture`: a zero-size token whose constructor is `pub(crate)`, minted only by `Call::ui_with_gesture()`.
  - `Call { surface: Surface, gesture: Option<UserGesture> }`, with constructors `Call::ui()`, `Call::ui_with_gesture()`, `Call::script()`, `Call::internal()`.
  - `trait Command: 'static`:
    - `const ID: &'static str; const KIND: Kind; const ACCESS: Access; const SURFACES: Surfaces;`
    - `type Params: DeserializeOwned + JsonSchema; type Output: Serialize + JsonSchema;`
    - `fn available(s:&BrowserState) -> Result<(), DisabledReason> { Ok(()) }`
    - `fn examples() -> Vec<Example<Self::Params>>;`
    - `fn run(ctx:&mut Ctx<'_>, p:Self::Params) -> Result<Outcome<Self::Output>, CmdError>;`
  - `Outcome<T>::{Ready(T), Pending(ReplyId)}`.
  - `CmdError { code: ErrorCode, message: String }`.
  - `Ctx<'a>`:
    - `state(&self) -> &BrowserState`, `now(&self) -> Millis`, `surface(&self) -> Surface`;
    - `emit(&mut self, e: Event)`, `effect(&mut self, f: Effect)`, `pending(&mut self, wait: Wait) -> ReplyId`.
  - `Effect`:
    - `CreateView{tab, url: Option<SiteUrl>, private: bool}`, `DestroyView{tab, snapshot: bool}`, `RestoreView{tab}`;
    - `Navigate{tab,url}`, `Reload{tab}`, `Back{tab}`, `Forward{tab}`;
    - `InstallRules{json: String, hash: [u8;32]}`, `FocusField`;
    - `Eval{tab, script: String, reply: ReplyId}`, `Screenshot{tab, path: PathBuf, reply: ReplyId}`;
    - `KillContentForTest{tab}`, `Timer{after: u64, reply: ReplyId}`.
  - `Wait::{Loaded(TabId), Eval, Timer}`.
  - `ports::WebEngine` trait:
    - `capabilities(&self) -> Capabilities`;
    - `apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError>`.
  - `Capabilities { content_rules, user_scripts_at_start, isolated_world, session_state, kill_for_test: bool }`.
  - `WebEvent` (from the web engine to `emblem-engine`):
    - `Committed{tab,url}`, `Title{tab,title}`, `LoadFinished{tab}`;
    - `ContentCrashed{tab}`, `EvalResult{reply, value: Result<String,String>}`, `ScreenshotDone{reply, ok: bool}`.
  - `ports::Host` trait:
    - `persist(&mut self, p: Persisted<Record>)`;
    - `reply(&mut self, id: ReplyId, v: Result<serde_json::Value, EngineError>)`.
  - `CommandSpec`, `spec::<C>()`, `Registry::build(groups) -> Result<Registry, RegistryError::{Duplicate, BadId}>`, `Registry::get`, `Registry::iter`. A `BadId` is any id that breaks the Global Constraints rule.
  - `EngineError { code: ErrorCode, message: String }`.

- [ ] **Step 1: Write failing tests:**
  - `registry_rejects_duplicate`;
  - `registry_rejects_bad_ids` (`tab_new`, `tab.new.x`, `Tab.new`);
  - `gesture_token_not_constructible_outside_crate` (a `compile_fail` doctest);
  - `ctx_collects_events_and_effects_in_order`.
- [ ] **Step 2:** Run `cargo test -p emblem-engine`. Expected: FAIL.
- [ ] **Step 3:** Implement, porting from Mesh's `spec.rs` with the `BoxFuture` removed.
- [ ] **Step 4:** Run the tests again. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(engine): command contracts, registry, ports, effects"`

### Task 12: `Engine::execute` and the commands-complete gate (R5)

**Files:**
- Create: `crates/emblem-engine/src/engine.rs`, `crates/emblem-testkit/src/{fake_web,fake_host,panic_cmd}.rs`
- Modify: `xtask/src/commands_complete.rs` (switch it on)

**Interfaces:**
- Consumes: Task 11.
- Produces:
  - `Engine::new(registry: Registry, state: BrowserState, clock: Arc<dyn Clock>) -> Engine`.
  - `Engine::execute(&mut self, id:&str, params: Value, call: Call, web:&mut dyn WebEngine, host:&mut dyn Host) -> Result<Outcome<Value>, EngineError>`. The order is fixed:
    1. look up (`NotFound`);
    2. surface (`SurfaceDenied`);
    3. access, where `Gesture` without a token is `GestureRequired`;
    4. `available` (`Unavailable`);
    5. parse (`BadParams`);
    6. `run` under `catch_unwind(AssertUnwindSafe)`, where a panic becomes `Internal` with `state` untouched;
    7. apply events to state;
    8. persist through `Persisted::from_event`;
    9. apply effects through `web`, mapping `CreateView`'s returned `SurfaceId` into `state` via `Event::TabLife`.
  - `Engine::on_web_event(&mut self, e: WebEvent, web, host)`: routes each event to the internal command `tab.webEvent`.
  - `Engine::snapshot(&self) -> &BrowserState`.
  - `Engine::list(&self, surface: Surface) -> Vec<&'static str>`.
  - testkit:
    - `FakeWeb { created: Vec<TabId>, destroyed: Vec<TabId>, rules_installed: u32, caps: Capabilities }`;
    - `FakeHost { persisted: Vec<Record>, replies: Vec<(ReplyId, …)> }`;
    - `PanicCmd` (id `test.panic`).
  - commands-complete gate rules:
    - every registered command has at least one example;
    - every example's params pass `check_params`;
    - every `SCRIPT` command's id is listed in `apps/emblem-bench`'s help text;
    - every `Flags::all()` entry defaults `false`.

- [ ] **Step 1: Write failing tests:**
  - `panic_returns_internal_and_state_untouched`;
  - `script_surface_denied_for_ui_only_command`;
  - `gesture_required`;
  - `events_applied_before_effects`;
  - `private_events_not_persisted`;
  - `unavailable_reports_reason`.
- [ ] **Step 2:** Run `cargo test -p emblem-engine`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p emblem-engine && cargo xtask verify`. Expected: PASS. `commands-complete ok` (zero commands yet counts as ok).
- [ ] **Step 5: Commit:** `git commit -am "feat(engine): Engine::execute with fixed order and catch_unwind (R5); commands-complete gate"`

### Task 13: Tab commands and lifecycle wiring (R1, R5)

**Files:**
- Create: `crates/emblem-engine/src/cmds/{mod,tab,tabs,window}.rs`

**Interfaces:**
- Consumes: Tasks 6, 11, 12.
- Produces `cmds::all() -> Vec<Vec<CommandSpec>>` with the commands below.

  **User commands** (surfaces `UI | SCRIPT` unless noted):

  | Id | Params | Notes |
  |---|---|---|
  | `tab.new` | `{url?: String, private?: bool, background?: bool}` | |
  | `tab.newPrivate` | | |
  | `tab.close` | `{id?}` | |
  | `tab.reopen` | | |
  | `tab.select` | `{id}` | |
  | `tab.selectIndex` | `{index: u8}` | |
  | `tab.selectNext`, `tab.selectPrev` | | |
  | `tab.move` | `{id, to}` | |
  | `tab.pin` | `{id, pinned}` | |
  | `tab.navigate` | `{id?, url}` | Runs `clean_link` first |
  | `tab.reload`, `tab.back`, `tab.forward` | `{id?}` | |
  | `window.toggleTabsPosition` | | UI only |
  | `window.probe` | | Query, SCRIPT only; returns `{tabs:[{id,title,url,life,pinned,private}], selected}`. Private tabs are omitted unless the world is a test world. |

  **Internal commands:**
  - `tabs.tick {}` runs `lifecycle::tick`; each `Sleep` emits `TabLife Sleeping` plus `DestroyView{snapshot:true}`.
  - `tabs.memoryPressure {level}` sets the pressure, then ticks.
  - `tab.webEvent {event}`:
    - `ContentCrashed` with the tab on screen: `Crashed{auto_reloaded:true}` and a `Reload`;
    - `ContentCrashed` when the tab is already `Crashed{auto_reloaded:true}`: stays `Crashed`, no reload;
    - `Committed` and `Title` update the tab;
    - `LoadFinished` resolves `Wait::Loaded`.
  - `session.restore {doc}` builds the strip; only the selected tab gets `CreateView`.

  **Test-world-only commands** (SCRIPT; `available` only when `world.is_test()`, which `BrowserState` carries as `world_is_test: bool`):
  - `tab.crashForTest {id}`, which also needs `caps.kill_for_test`;
  - `tabs.pressureForTest {level}`, which runs the same path as `tabs.memoryPressure`.

- [ ] **Step 1: Write failing tests** (engine level, with `FakeWeb`):
  - `restore_50_creates_one_view`;
  - `tick_destroys_views_for_sleeping`;
  - `select_sleeping_restores_view`;
  - `crash_reloads_once_not_twice`;
  - `probe_hides_private_on_real_world`;
  - `new_tab_creates_view_immediately`;
  - `navigate_strips_click_ids`;
  - `close_selected_selects_neighbour`.
- [ ] **Step 2:** Run `cargo test -p emblem-engine cmds`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p emblem-engine && cargo xtask verify`. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(engine): tab, tabs, window commands; lifecycle and crash recovery wiring"`

### Task 14: Field, history, Shield and page commands

**Files:**
- Create: `crates/emblem-engine/src/cmds/{field,shield,page}.rs`

**Interfaces:**
- Consumes: Tasks 8, 9, 13.
- Produces:

  | Id | Params / output | Surfaces |
  |---|---|---|
  | `field.focus` | effect `FocusField` | UI |
  | `field.suggest` | `{text}` → `Vec<Suggestion>` (Query; no effects, no network) | UI, SCRIPT |
  | `field.submit` | `{text, private?}` → navigates the selected tab or opens one | UI, SCRIPT |
  | `shield.pause` | `{host, paused}` → event `ShieldPaused` + effect `InstallRules` | UI |
  | `shield.install` | effect `InstallRules` from `DEFAULT` + paused hosts | INTERNAL, at launch |
  | `page.text` | `{id}` → `Pending`, `Eval` of `document.body.innerText` in the isolated world | SCRIPT |
  | `page.screenshot` | `{id, path}` → `Pending` | SCRIPT |
  | `tab.wait` | `{id, timeout_ms}` → `Pending`, resolved on `LoadFinished` or a timeout error | SCRIPT |

  `tab.webEvent Committed` records history: `Visited`, persisted only for non-private, non-bench tabs.

- [ ] **Step 1: Write failing tests:**
  - `suggest_has_no_effects`;
  - `submit_search_uses_engine`;
  - `submit_private_opens_private_tab`;
  - `visit_recorded_for_normal_tab_only`;
  - `shield_pause_reinstalls_rules_with_ignore`;
  - `wait_times_out`;
  - `page_text_resolves_from_eval_result`.
- [ ] **Step 2:** Run `cargo test -p emblem-engine cmds`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace && cargo xtask verify`. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(engine): field, shield, page commands; history recording"`

### Task 15: `emblem-sys-mac` (trampoline, view hosting, overlay, menus, pressure, proc)

**Files:**
- Create: `crates/emblem-sys-mac/src/{trampoline,host_view,overlay,menu,pressure,proc,safari}.rs`

**Interfaces:**
- Consumes: the P0 techniques, GPUI `Window`, primitives.
- Produces:
  - `trampoline::guard<R: Default>(f: impl FnOnce() -> R) -> R`: `catch_unwind`; on a panic it logs once, sends `Internal` to a registered sink, and returns `R::default()`.
  - `HostView`:
    - `HostView::attach(window:&gpui::Window) -> Result<HostView, SysError>`;
    - `place(&mut self, surface: SurfaceId, view: Retained<NSView>, bounds: gpui::Bounds<Pixels>)`;
    - `hide(&mut self, surface)`, `remove(&mut self, surface)`.
    - The two L5 crates never reference each other. `apps/emblem` asks `WkEngine::ns_view(SurfaceId) -> Option<Retained<NSView>>` and hands the view to `HostView::place`; `NSView` is the shared `objc2-app-kit` type, not a crate-to-crate dependency.
  - `Overlay`:
    - `Overlay::new(parent:&HostView, size) -> Overlay`, a borderless `NSPanel` child window hosting a second GPUI view;
    - `show_at(bounds)`, `hide()`.
  - `menu::install(items: &[(&'static str /*command id*/, &'static str /*title*/, &'static str /*accelerator*/)], on: impl Fn(&'static str) + 'static)`.
  - `pressure::subscribe(on: impl Fn(Pressure) + 'static)`, a `DispatchSource` memory-pressure source.
  - `proc::footprint_bytes(pid: i32) -> Result<u64, SysError>` (`proc_pid_rusage` `ri_phys_footprint`).
  - `proc::responsible_children(pid: i32) -> Vec<i32>`, using `responsibility_get_pid_responsible_for_pid` through `dlsym`, checked before use.
  - `safari::version() -> Option<String>`.

- [ ] **Step 1: Write failing tests:**
  - `guard_returns_default_on_panic`;
  - `footprint_of_self_is_nonzero`;
  - `responsible_children_includes_spawned_child` (spawn `/bin/sleep 5`, assert it's listed or that the lookup symbol is absent);
  - `safari_version_parses` (skip if Safari is missing);
  - `menu_accelerator_parse` (`cmd-shift-t` → ⇧⌘T).

  View hosting is checked through the app in Task 17.
- [ ] **Step 2:** Run `cargo test -p emblem-sys-mac`. Expected: FAIL.
- [ ] **Step 3:** Implement. Every ObjC callback and block body goes through `trampoline::guard`.
- [ ] **Step 4:** Run `cargo test -p emblem-sys-mac && cargo xtask verify --only unsafe`. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(sys-mac): trampoline, view hosting, overlay, menus, memory pressure, proc"`

### Task 16: `emblem-web-wk` (WebEngine on WKWebView)

**Files:**
- Create: `crates/emblem-web-wk/src/{lib,view,config,delegates,rules,snapshot,spi,eval}.rs`

**Interfaces:**
- Consumes: the `WebEngine` port, `Effect`, `WebEvent` (Task 11); `trampoline` is a dependency on `emblem-sys-mac`, which is forbidden between L5 crates. So `emblem-web-wk` keeps its own copy, `wk::guard`, with the same contract and test.
- Produces:
  - `WkEngine::new(world:&World, events: Sender<WebEvent>) -> Result<WkEngine, WebError>`, implementing `WebEngine`, plus the inherent `WkEngine::ns_view(&self, SurfaceId) -> Option<Retained<NSView>>`.
  - Config:
    - UA application name from `user_agent::application_name`;
    - `elementFullscreenEnabled = true`;
    - `javaScriptCanOpenWindowsAutomatically = true`;
    - a persistent `WKWebsiteDataStore`; real world: default; test world: `dataStoreForIdentifier` with a UUID derived from the world name (UUIDv5, namespace fixed in `config.rs`);
    - private tabs: `nonPersistentDataStore`, one per private tab.
  - An isolated `WKContentWorld` named `"Emblem"` for `Eval`.
  - Delegates:
    - `didCommit` → `Committed`; `title` KVO → `Title`; `didFinish` → `LoadFinished`;
    - `webViewWebContentProcessDidTerminate` → `ContentCrashed`;
    - alert/confirm/prompt answered with an `NSAlert` sheet on the window (P2 minimum).
  - Rules: `InstallRules` compiles with `WKContentRuleListStore` under the identifier `emblem-shield-<hex hash prefix 16>`. It first tries `lookUpContentRuleListForIdentifier` and compiles only on a miss, then adds the list to every view's controller.
  - Sleep:
    - `DestroyView{snapshot:true}` takes `takeSnapshot` and keeps `interactionState` in memory (`HashMap<TabId, (Retained<NSData>, Retained<NSImage>)>`);
    - `RestoreView` builds a new view, sets `interactionState`, and shows the snapshot until the first paint.
  - `spi::kill_content(view)` calls `_killWebContentProcess` if the view `respondsToSelector`; otherwise `caps.kill_for_test = false`.

- [ ] **Step 1: Write failing tests** (integration, in `tests/wk.rs`, `#[ignore = "needs WindowServer"]`, run by `xtask bench demo-local`):
  - `rules_compile_once_then_cache_hit` (two installs of the same hash → one compile; counter behind `cfg(test)`);
  - `isolated_eval_not_visible_to_page` (the page defines `window.x=1`; isolated eval of `typeof x` → `"undefined"`);
  - `private_store_is_non_persistent`;
  - `ua_contains_safari_token`.
- [ ] **Step 2:** Run `cargo test -p emblem-web-wk -- --ignored`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test -p emblem-web-wk -- --ignored && cargo xtask verify --only unsafe`. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(web-wk): WKWebView engine: config, delegates, rules cache, sleep snapshots, isolated eval"`

### Task 17: `apps/emblem` (GPUI app)

**Files:**
- Create: `apps/emblem/src/{main,app,world_args,wiring,timers}.rs`, `apps/emblem/src/ui/{window,tab_row,field,suggestions,page_slot,theme}.rs`

**Interfaces:**
- Consumes: everything above.
- Produces the runnable app with this launch sequence:
  1. Parse `--world NAME` (debug builds default to `dev`).
  2. `Store::open`. On `Locked`, activate the running instance through `NSRunningApplication` with our bundle id and the same world (the world name is passed in the `EMBLEM_WORLD` env of the first process; the check uses a lock file holding its pid) and exit 0.
  3. Load settings, history and session.
  4. Build `Engine` with `cmds::all()` and `WkEngine`.
  5. Run `shield.install`, then `session.restore` (a blank tab if `None`).
  6. Install menus from `Keymap::default()`, subscribe to memory pressure, and start a `tabs.tick` timer every 30 s.

  The UI:
  - `WindowView` renders `engine.snapshot()`. The tab row sits at the top or the left (`settings.tabs_position`): pinned tabs as a letter tile, others as letter + title, the selected tab showing `site_identity` (registrable domain in ink, subdomain dimmed, "Not secure" for http). Clicks and drags dispatch `tab.*`.
  - The field dispatches `field.suggest` on each keystroke and shows the `Suggestions` overlay below itself (`Overlay`); Enter dispatches `field.submit`.
  - `PageSlot` places the selected tab's surface through `HostView::place` each frame and hides the others.
  - Theme: one light/dark pair per colour in `theme.rs`, following the system appearance.
  - Quit: `WriterHandle::shutdown()`.

- [ ] **Step 1: Write failing tests:**
  - `world_args_parse` (`--world t1`, none in debug → `dev`, a bad name errors);
  - `keymap_installs_all_commands_known` (every keymap id exists in the registry).

  The UI itself is verified by Task 19's demo.
- [ ] **Step 2:** Run `cargo test -p emblem`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo run -p emblem -- --world t1`, open three sites, quit, relaunch: three tabs are restored and only the selected one has loaded. Then run `cargo test -p emblem && cargo xtask verify`. Expected: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(app): GPUI window, tab row, field with suggestions overlay, page hosting, launch wiring"`

### Task 18: Script socket and `emblem-bench` (F13, R9)

**Files:**
- Create: `apps/emblem/src/script.rs`, `apps/emblem-bench/src/main.rs`

**Interfaces:**
- Consumes: `Engine::execute` with `Call::script()`, `ReplyId` resolution via `Host::reply`.
- Produces:
  - Socket protocol: newline-delimited JSON. Request `{"id":<u64>,"cmd":"<command id>","params":{…}}`; response `{"id":…,"ok":<value>}` or `{"id":…,"err":{"code":"<ErrorCode>","message":"…"}}`.
  - The server:
    - listens on `<profile>/script.sock` (mode 0600), on a background thread that forwards requests to the GPUI main thread through a channel;
    - checks the peer uid (`nix::unistd::getpeereid`) and closes the connection if it's not ours;
    - refuses to start on the real world unless `settings.script_socket`.
  - Bench tabs: `tab.new` from the script surface sets `origin: Bench`.
  - CLI: `emblem-bench --world NAME <verb> [args]`. The verbs are `open <url>`, `wait <id> [ms]`, `text <id>`, `shot <id> <path>`, `probe`, `close <id|all>`, `crash <id>`, `pressure <warning|critical>` (test worlds only), and `raw <cmd> <json>`. The help text lists every SCRIPT command id (the commands-complete gate checks this).

- [ ] **Step 1: Write failing tests:**
  - `protocol_round_trip`;
  - `peer_uid_mismatch_rejected` (unit, on a fake uid);
  - `real_world_refused_when_off`;
  - `bench_tabs_not_in_session`. This is an engine-level test: `tab.new` via `Call::script()`, then `SessionDoc::capture` excludes the tab.
- [ ] **Step 2:** Run `cargo test -p emblem -p emblem-bench`. Expected: FAIL.
- [ ] **Step 3:** Implement. `tabs.memoryPressure` is INTERNAL; the `pressure` verb maps to the test-only SCRIPT command `tabs.pressureForTest`, which is available only in test worlds.
- [ ] **Step 4:** Run `cargo run -p emblem -- --world t1 &`, then `cargo run -p emblem-bench -- --world t1 open https://example.com`, `wait 2`, `text 2`. Expected: the text contains "Example Domain". Then `cargo xtask verify`: PASS.
- [ ] **Step 5: Commit:** `git commit -am "feat(script): socket surface and emblem-bench CLI (F13, R9)"`

### Task 19: `cargo xtask bench`: measurement, `demo-local` and `demo`

**Files:**
- Create: `xtask/src/bench/{mod,measure,fixtures,demo_local,demo}.rs`, `xtask/fixtures/{page-a,page-b,ad-host,form}.html`, `xtask/fixtures/sites-50.txt`

**Interfaces:**
- Consumes: `emblem-sys-mac::proc` (xtask is tooling and may depend on it), the `emblem-bench` protocol, `Budgets::DEFAULT`.
- Produces:
  - `measure::sample(pid) -> Sample { own_bytes, total_bytes, cpu_percent }`: total = own + `responsible_children` footprints; CPU comes from `proc_pid_rusage` deltas over 30 s.
  - **`cargo xtask bench demo-local`** builds a release binary, starts a static fixture server on `127.0.0.1:<random>` (pages A and B, an `ad-host` page that loads `http://ads.fixture.test/…` mapped through a test Shield list), launches `emblem --world bench-<pid>`, and asserts, writing `target/bench/demo-local.json`:
    1. A session of 50 fixture tabs restores with exactly 1 content process (the count of `responsible_children` named `com.apple.WebKit.WebContent` is ≤ 2, allowing the spare).
    2. The field is usable within `cold_start_ms`, measured as process start → the first `window.probe` answer.
    3. After `pressure critical`, background views are destroyed (`probe` lives).
    4. The ad request is blocked (the fixture server never sees `/ad.js`).
    5. A private tab's marker URL is absent from every file in the world folder after quit.
    6. `crash <id>` on the selected tab gives one reload, and a second crash leaves it `Crashed` (no loop).
    7. Own footprint ≤ `own_process_mb` with 50 restored tabs.
    8. Idle CPU < 0.5 % over 30 s.

    It exits 1 if any check fails, and removes the world folder at the end.
  - **`cargo xtask bench demo`** (manual, the owner's Mac): the 50 real sites from `sites-50.txt`. It runs the design §6 script on:
    - Emblem;
    - Safari via `safaridriver` (WebDriver on localhost);
    - the installed Search, launched with `open -a Search --env SEARCH_PROBE=emblem-bench` and driven over its own `bench.sock` in that test world (if Search refuses the socket in a test world, the command prints the one manual step and exits 2).

    It prints a table (own / total / idle CPU / blocked requests per browser) and exits 0 only on the design's pass criteria.

- [ ] **Step 1: Write failing tests:**
  - `sample_sums_children` (unit, with a fake proc source);
  - `demo_local_report_shape` (parse a canned JSON report);
  - `budgets_compare` (a report over budget fails).
- [ ] **Step 2:** Run `cargo test -p xtask bench`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo xtask bench demo-local`. Expected: all 8 checks PASS and exit 0. Add `cargo xtask bench demo-local` to `scripts/ci-local.sh` behind `EMBLEM_CI_UI=1` (it needs a logged-in GUI session).
- [ ] **Step 5: Commit:** `git commit -am "feat(xtask): bench measurement, demo-local automated demo, real-site demo"`

### Task 20: P2 close-out

**Files:**
- Create: `log/devlog/YYYY-MM-DD-p2-demo.md`

- [ ] **Step 1:** Run `scripts/ci-local.sh && EMBLEM_CI_UI=1 cargo xtask bench demo-local`. Expected: exit 0.
- [ ] **Step 2:** Run `cargo xtask bench demo` (with the network on and Safari closed). Record the table in the devlog. If Emblem's total isn't lower than both Safari's and Search's, the devlog says so with the numbers, and the owner decides. The phase is not quietly marked passed.
- [ ] **Step 3:** In the devlog: what landed, the numbers, every `[decided-by-agent]` ruling, and "Still open" (P3 items: favicons, `emblem-net`, `emblem-mcp`, pop-up gesture ledger, held dialogs, bfcache scroll).
- [ ] **Step 4: Commit:** `git add log && git commit -m "docs(devlog): P2 demo results"`
