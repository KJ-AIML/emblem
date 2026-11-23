# Emblem: design

- **Status:** Accepted 2026-11-06 (owner: "Yup")
- **Date:** 2026-11-06
- **Where this lives:** `sogd-ws/docs/emblem/` for now. Task 1 of the plan copies it into `repos/emblem` as `docs/decisions/ADR-001-emblem-design.md`.
- **Companion:** `search-port-inventory.md` in this folder, a feature-by-feature map of the Search browser, which is the functional reference.

How to read the labels:

- **[owner]**: the owner said it in the design conversation (2026-11-06).
- **[call]**: the designer chose it, because the owner delegated every decision ("up to your call"). Every [call] is open to change.
- Unlabelled text explains or follows from the labelled decisions.

---

## 1. Intent

### The problem

The owner likes what the Search browser does: one field, quiet tabs, ads blocked before load, passwords in the keychain. They want their own browser that does the same things **[owner]**, with three differences:

- **Written in Rust, not Swift.** All of our code is Rust **[owner]**.
- **Their own architecture.** The owner's reference architecture (talvyn-crm-archetype and talvyn-mesh) is better than Search's **[owner]**. Search tells us *what* to build, never *how*.
- **Lighter on CPU and memory than anything they use today** **[owner]**. They rejected Servo and Chromium as "RAM eaters" **[owner]**. They asked for something new, citing Lightpanda as an example **[owner]**.

### What Emblem is

A desktop web browser with its own name and its own icon (the emblem) **[owner]**. It is drawn with GPUI, the GPU-native Rust UI framework from Zed **[owner]**. Pages are shown by the system's own web engine on each OS **[call]**.

### What Emblem is not

- **Not a web engine.** Writing an engine that runs today's sites is a multi-year, many-person project. Ladybird has been at it since 2022 and still has no alpha. Emblem hosts engines; it does not write one. **[call]**
- **Not a Chromium or Servo shell** (rejected for memory) **[owner]**.
- **Not a Search fork.** No Swift, no copied structure. Search is the functional reference, read like a spec. **[owner]**
- **Not a Talvyn product.** It borrows the Talvyn architecture and process as a reference only. **[owner]**

### Why a new browser, not a port

Search's architecture is one file per concern on SwiftUI, with state spread across singletons. The owner wants layered crates, one command registry, pure domain logic, and gates that enforce all of it **[owner]**. Moving to Rust and GPUI also means none of Search's UI code transfers. So we keep the behaviour and rebuild everything else. **[call]**

### Who it is for

The owner first, as a daily driver on their Mac **[call]**. Then anyone on macOS, Windows or Linux who wants a quiet, light browser **[call]**.

---

## 2. Goals, non-goals, anti-goals

### Goals

- **G1.** Search's features, rebuilt in Rust and GPUI (see section 3 and the inventory), in phases. Lean core first. **[owner]** (parity) / **[call]** (phasing)
- **G2.** Measurably lighter than Safari, Search and Chrome for the same set of tabs. This is the reason Emblem exists. **[owner]**
- **G3.** One Rust codebase for macOS, Windows and Linux. macOS first. **[call]**
- **G4.** The owner's architecture and quality bar: layered crates, one command registry, deny lints, never crash, `xtask verify` gates. **[owner]**

### Non-goals (version 1)

- Writing a web engine, a JavaScript engine or a layout engine. **[call]**
- Sync, accounts, a cloud of our own. Search does without them on purpose; so does Emblem. **[call]**
- Search's AI features (the side-panel AI, the local AI engine in `Engine/search-ai-engine.cpp`), page translation, and AppleScript. They are add-ons for after parity. **[call]**
- Chrome extensions on Windows and Linux, until after P7/P8. WebView2 hosts a Chromium subset (`AddBrowserExtensionAsync`), so Windows gets them later; WPE has none, so Linux would need a runtime written from scratch. **[call]**
- Mobile. **[call]**

### Anti-goals: what would make Emblem a failure even if it works

1. **Emblem uses more memory or CPU than Safari for the same tabs.** Lightness is the product; a heavy Emblem has no reason to exist. **[call, from the owner's stated reason]**
2. **Emblem sends anything anywhere the user didn't ask for.** No telemetry, no analytics, no crash upload. This carries over Search's promise. **[call]**
3. **A page, an extension or a script can crash the window or read your passwords.** **[call]**
4. **A private tab leaves a trace on disk.** **[call]**
5. **Real sites break** (Gmail, Google Docs, YouTube, banking) because of something Emblem did. **[call]**

---

## 3. Core features

"Search" in the right-hand columns means the behaviour Search has today; the inventory has file references.

| # | Feature | Covers (v1) | Does not cover (v1) |
|---|---|---|---|
| F1 | **Window & tab row** | One window; tabs across the top or down the left; pinned tabs as icons; `⌘1`–`⌘9`; `⌃Tab` order; drag to reorder; close/reopen; the sidebar folded with `⌘S` | Several windows (F14), tab groups |
| F2 | **Lazy tabs, sleep, unload** | Restored tabs cost nothing until clicked; idle background tabs go to sleep; old ones are unloaded to a record; a per-tab memory budget; "keep this site awake" | A memory UI beyond the tab's own indicator |
| F3 | **One field** | Address or search in one field; completion from your own history and bookmarks; nothing typed leaves the Mac before Return; `⌘L`, `⇧⌘V`, site search shortcuts | Suggestions from the search engine (an add-on, off by default, as in Search) |
| F4 | **Shield (ad and tracker blocker)** | A short curated list (ad and tracker domains plus whole-class ad slots, as Search's ~44 domains), compiled once into the web engine's native blocker and enforced before any request; YouTube player-ad stripping; Global Privacy Control; click-ID stripping; on by default; paused per site | Full EasyList (an opt-in add-on: big lists cost hundreds of MB to compile, and Search measured AdBlock lists pushing past 1 GB) |
| F5 | **Session** | Tabs, pins and their order come back after a restart or a crash | Session history across many windows (F14) |
| F6 | **Private tabs** | Own cookie jar, nothing written to disk, gone when closed | Private windows |
| F7 | **Curtain (hide anything)** | `⇧⌘H`, click an element, and it stays hidden on that site before first paint; `⇧⌘U` lists and restores | Element-picking across frames on Windows and Linux (partial) |
| F8 | **History, bookmarks, downloads** | Each a panel, searchable, one keystroke away; bookmarks bar (off by default); downloads pause and resume | Bookmark sync |
| F9 | **Reading mode, find, PiP** | `⇧⌘R` article view; `⌘F` with "3 of 17"; `⇧⌘P` floats the video above every app | — |
| F10 | **Passwords & passkeys** | Offer to save a sign-in once it has actually worked; offer saved accounts under the field, never filled on their own; the system keychain; Touch ID to reveal or copy; the OS passkey sheet | Importing passwords from other browsers (P5) |
| F11 | **Settings as a page** | Searchable settings in a tab; every new feature has its switch here, off by default | — |
| F12 | **Extensions** (macOS 15.4+) | Chrome Web Store install, verified CRX3, WebKit's extension engine, plus the shims Search adds | Windows and Linux (non-goal for v1) |
| F13 | **Script & agent surface** | A local socket and a CLI (`emblem-bench`) and an MCP server that drive a *test world* of the app: open, wait, read, click, type, screenshot, probe. This is how Emblem is tested from day one. | Driving the user's real browser profile by default |
| F14 | **Spaces, profiles, split view, multiple windows** | Spaces (sets of tabs), profiles (separate sign-ins), two pages side by side, `⌘N` | — |
| F15 | **Updates** | Daily check (Search's code checks hourly; daily is enough), download, signature and checksum verified, links only https on the feed's own host, applied on next launch, never restarts by itself | Delta updates |
| F16 | **Lite tabs** (experiment) | Pages that don't need JavaScript (articles, docs, search results, reading mode) can open in Blitz, a pure-Rust HTML/CSS renderer, at a fraction of the memory. Blitz borrows Stylo (the CSS engine Firefox and Servo share), but not Servo itself, so the "no Servo" decision still holds. | Any page that needs JavaScript; it falls back to the system engine |

### The platform layer underneath

**Engines.** Each OS uses the web engine it already ships **[call]**:

| OS | Engine | Binding (ours, in Rust) | Notes |
|---|---|---|---|
| macOS 14+ | WebKit, `WKWebView` | `objc2-web-kit`, `objc2-app-kit` | A system framework, so its code pages are shared with Safari and nothing ships. Its content, GPU and network processes are Emblem's own. The lightest choice on a Mac. |
| Windows 10/11 | WebView2 (Edge's Chromium runtime) | `webview2-com` | The runtime is installed with the system, so nothing extra ships. Its processes are Emblem's own (one browser process per user-data folder), not shared with Edge. It's heavier than WebKit, so F2 matters more here. **Needs the owner's OK (§11).** |
| Linux | WPE WebKit | Our own bindings to WPEPlatform | WPE is built for embedding without a toolkit. It hands back frames (DMA-BUF) rather than a child window, so the page is drawn as a GPUI texture. No ready crate exists, so this is the costliest port. WebKitGTK is **not** a fallback: it can only embed in a GTK window. |
| any (later) | Blitz (lite tabs), Servo, Ladybird | through the same port | They plug in if they ever beat the system engine |

Every engine implements one `WebEngine` port and reports a **capability set** (`content_rules`, `user_scripts_at_start`, `isolated_world`, `session_state`, `extensions`, `passkeys`, `reparent_view`, `download_resume`, `itp`, …). A feature that needs a capability is hidden where it's missing, never broken. **[call]**

**Every adapter must also do what Search learned the hard way** (inventory §5). This list is the adapter's acceptance checklist:
- Send a user agent that matches the platform's own browser (Safari on macOS). Otherwise Google serves a 2010-era page or flags a robot.
- Turn on element full screen.
- Answer every alert, confirm, prompt and file picker. An unanswered `confirm()` returns false.
- Gate pop-ups with our own user-gesture ledger, not the web engine's synchronous check, which rejects async sign-ins.
- Hold dialogs, basic-auth sheets and certificate warnings from background tabs until the tab is visited.
- Restore the scroll position for bfcache pages with `scrollRestoration='manual'`.
- Recover a crashed content process: reload at once if the tab is on screen, otherwise on return, at most once in a row (R5).

**Our scripts run where pages can't see them.** Find, Curtain, password forms and Dusk run in an isolated script world, so a page can't read or spoof them (WKWebView's `WKContentWorld`, WPE's `WebKitScriptWorld`). WebView2 has no isolated-world option in its script API, but it can reach one through the DevTools protocol (`Page.addScriptToEvaluateOnNewDocument` with a `worldName`, sent through `CallDevToolsProtocolMethod`). P7's first task proves that path; until it does, the features that need `isolated_world` stay off on Windows. **[call]**

**Words used here.** In this doc, *web engine* means the page engine (WebKit, WebView2, WPE). *`emblem-engine`* means our command engine (`Engine::execute`). Neither word is used for the other.

**Pages inside a GPUI window [call].** GPUI draws the window, the tab row and the field. The `WebEngine` port hands the UI a page surface that is one of two kinds, both from day one:
- **`NativeView`**, used on macOS and Windows: an `NSView` or child `HWND` placed into a GPUI layout slot. Anything that must overlap the page (address suggestions, menus, the Curtain picker, toasts) is drawn in a small borderless child window above it, or through window composition where the platform allows. GPUI Kit's `gpui-webview` shows both work.
- **`Texture`**, used on Linux: WPE frames drawn by GPUI like an image, so overlays are just GPUI elements on top. Input is forwarded to WPE. This needs an external-texture hook in GPUI, which may be an upstream patch; that is P8's first risk. Wayland has no positioned child windows, so the overlay-window approach can't work there.

This is the riskiest piece, so P0 proves `NativeView` before anything else.

**Shortcuts while a page has focus [call; corrected by P0, 2026-11-06].** The P0 spike measured how keys flow on macOS:
- **⌘ and ⌃ shortcuts reach GPUI first,** even while the web view is first responder, because GPUI's view handles `performKeyEquivalent:`. So app shortcuts (`⌘L`, `⌘1`–`⌘9`, `⇧⌘H`, …) are GPUI key bindings, and each is also listed in the menu bar.
- **Edit shortcuts belong to the page.** `⌘C`, `⌘V`, `⌘X`, `⌘A` and `⌘Z` must be `NSMenu` items with the standard selectors, not GPUI bindings; otherwise the page never gets them.
- **Unhandled keys are swallowed.** A key the page ignores travels up the responder chain and would land in the GPUI field. So each web view sits in a container view that swallows unhandled keys.
- **Clicks need an explicit focus move.** A click on GPUI content doesn't take first responder back from the page, so the app calls `makeFirstResponder` explicitly.

On Windows, accelerators play the menu's role.

**Private web engine SPI [call].** Allowed on macOS, as Search does, because several decided behaviours exist only there: the 60 fps cap, ITP, page mute, the content-process termination reason used by R5, and printing. Each SPI call:
- sits in `emblem-web-wk::spi`, the only place SPI is called;
- is checked with `respondsToSelector` or `dlsym` before use;
- reports its own capability flag, so a macOS update that removes one turns that feature off instead of crashing.

Emblem doesn't ship through the Mac App Store, so SPI is allowed.

**Memory model (F2), in numbers [call]:**

| State | Holds | Moves on |
|---|---|---|
| Active | A live web view, on screen | On switching away → Background |
| Background | A live web view, timers throttled by the web engine | After 15 min unused → Sleeping. Memory-pressure *warning* → 5 min; *critical* → now |
| Sleeping | A snapshot (at backing scale) plus the web engine's session state (back/forward, scroll, form state); web view destroyed | When clicked → Active (restore) |
| Record | URL, title and icon only, in the store (restored and never opened) | When clicked → Active |

Timings are blueprint settings. Search uses 30 min; Emblem defaults to 15 because lightness is the product **[call]**. A tab never sleeps while it is on screen, plays audio, is in a call, has a download running, is floating, has unsent form text, or is a "keep awake" site. These exemptions come from Search. Pins in other spaces, and every tab when the last window closes, sleep at once. `emblem-engine` keeps **one** warm spare web view, created at the first idle moment after launch (never during it). A new tab takes it and opens in about 10 ms; the next spare is made at the next idle moment. The spare is not a tab and doesn't count against R1. **[call]**

**Private tabs and sleep [call].** A private tab sleeps like any other tab, but its snapshot and session state stay in memory, never on disk. It is never restored after a restart or a crash. On Windows, WebView2 has no API to save back/forward history, so a sleeping tab there keeps only its URL and scroll position. On macOS, `interactionState` doesn't promise to keep form state, so "unsent form text" is detected by our script and the tab is kept awake instead.

**Other CPU and energy rules [call]:** 60 fps for pages by default, 120 Hz only on power (Search measured about 1.5× energy at 120 Hz). Return freed memory to the OS after big one-off jobs (`malloc_zone_pressure_relief` on macOS, `malloc_trim` on Linux). Disk writes go through one debounced writer that drops a write once a newer one for the same record is queued.

**Performance budgets [call]**, checked by `xtask bench` on every release:

- Emblem's own process (UI + engine, not the page processes): **≤ 60 MB** with 50 restored tabs, **0 % CPU** when idle (GPUI redraws only on change; no polling timers).
- Cold start to a usable field: **≤ 200 ms** on Apple silicon. New tab: **≤ 10 ms**.
- App size: **≤ 20 MB**.
- The same 20-site browsing script uses less total memory (Emblem + its page processes) than Safari and Search running it.

### How each feature behaves

**F1 Window & tab row.** The row is GPUI, drawn from a `TabsView` snapshot. Each user action is a command (`tab.new`, `tab.close`, `tab.move`, `tab.pin`, `tab.select`). The view never mutates state itself. Dragging computes the drop target in the domain (`tabs::drop_target`), so it's testable without a window.

**F2 Lazy tabs, sleep, unload.** `domain::tabs::Lifecycle` is a pure state machine over a `Clock`. `emblem-engine` applies its transitions: creating or destroying web views through the `WebEngine` port, and capturing snapshots before sleeping. With a fake clock, every timing is a unit test.

**F3 One field.** `domain::address::interpret(input) -> Go(Url) | Search(Query) | Shortcut(..)` is pure. Suggestions rank from an in-memory index built lazily from the store (prefix plus fuzzy match, with typo forgiveness as in Search). Ranking is pure; the index lives in `emblem-engine`. No network before Return (R2).

**F4 Shield.** `domain::shield` holds the curated list as data and turns it into one rule IR. It can also parse an EasyList subset for the opt-in add-on. Each engine adapter compiles the IR to its native blocker: `WKContentRuleList` on macOS, `WebKitUserContentFilterStore` on Linux (same JSON), and a `WebResourceRequested` filter on Windows, where it costs a round trip per request, so Windows also sets `TrackingPreventionLevel`. Compiled rules are cached by the list's hash, so a normal launch compiles nothing. GPC is the `Sec-GPC: 1` header plus `navigator.globalPrivacyControl`. Click IDs (gclid, fbclid, …) are stripped in `domain::clean_link` before navigation. List updates come through `emblem-net` (R2's allow-list).

**F5 Session.** Commands emit `SessionChanged`. The persistence worker debounces it to one write per second at most (no write on every keystroke). A crash loses at most a second.

**F6 Private tabs.** A private tab gets a non-persistent data store from the web engine. Its events carry `Persistence::Never`, so the store refuses them at the type level (R4).

**F7 Curtain.** Per-site selectors are stored, then injected as a stylesheet at document start through `user_scripts_at_start`. The picker is an overlay window (see "Pages inside a GPUI window").

**F8 History, bookmarks, downloads.** Each is a domain module plus a store table plus a GPUI panel. Downloads are driven by the web engine's download delegate; pausing and resuming use the web engine's resume data.

**F9 Reading mode, find, PiP.** Reading mode takes the page's HTML from the web engine and extracts the article in pure Rust (readability-style extraction in `domain::reader`), then renders it as a GPUI view, or as a lite tab once F16 exists. Find and PiP use web engine capabilities.

**F10 Passwords & passkeys.** A `Vault` port is implemented with the macOS keychain, the Windows Credential Manager, and the Secret Service on Linux. Offering is pure (`domain::vault::offers(site, field_kind)`): only on the saved site, only in real sign-in fields. Saving happens only after a sign-in actually succeeds. Every vault command is UI-only (R3).

**Passkeys [call].** On macOS, Emblem runs the WebAuthn ceremony itself, as Search does, through `ASAuthorizationWebBrowserPublicKeyCredentialManager`, and never lets WebKit run conditional mediation, which can wedge the OS agent until reboot. This needs Apple's restricted `com.apple.developer.web-browser.public-key-credential` entitlement and a Developer ID provisioning profile. The owner has no Apple developer account yet, so passkeys wait for P4b and stay hidden until then (capability `passkeys` = false). Passwords work without them. On Windows, WebView2 handles WebAuthn natively through Windows Hello. On Linux, P8 decides (no platform authenticator; `libfido2` for security keys).

**F11 Settings.** The settings schema lives in the blueprint with typed defaults. The page is generated from the schema, so a setting can't exist without a switch.

**F12 Extensions.** Only on macOS 15.4 and later, through `WKWebExtension`. CRX3 signature verification and unpacking are pure Rust in the domain. The shims for missing Chrome APIs are ported behaviour, written fresh.

**F13 Script & agent surface.** It's the same command registry on another surface. `emblem-bench` and `emblem-mcp` talk to a Unix socket (a named pipe on Windows) that only a *test world* opens by default (`--world NAME`, its own profile folder), as Search does. The user's real profile opens the socket only if they switch on "Let a script drive Emblem", and it never exposes private tabs or vault commands (R3, R4).

**F14–F16** follow the same pattern; they are detailed when their phase is planned.

---

## 4. Rules that protect the anti-goals

Each rule is enforced in the domain, engine or `xtask verify`, and has a test. None is a UI convention.

- **R1. Memory has a budget (anti-goal 1).** Every tab is in exactly one `Lifecycle` state; `emblem-engine` is the only thing that creates web views, and only for Active/Background tabs. *Test:* with a fake clock, 50 restored tabs create 1 page web view (plus at most the one spare, after idle); idle timers move tabs to Sleeping; a memory-pressure event sleeps the oldest Background tabs first. *Gate:* `xtask bench` fails a release over the section 3 budgets.
- **R2. The network is an allow-list (anti-goal 2).** Only `emblem-net` may open a connection (`xtask verify[layers]` forbids HTTP crates elsewhere). Every request names a **purpose**, and each purpose has a fixed host rule:

| Purpose | Allowed host |
|---|---|
| `Update`, `FilterList` | Emblem's own feed host, https only |
| `Crx` | `clients2.google.com` |
| `Suggest` | The chosen search engine; only when switched on, never in private tabs |
| `Favicon`, `OpenSearch` | Only a URL the page itself declared, from a page the user loaded in a normal tab: no cookies, an ephemeral session, image or XML only, with a size cap |

The page's own traffic belongs to the web engine and isn't sent by us. *Test:* a request with no purpose, or to a host its purpose doesn't allow, fails with `ErrorCode::EgressDenied`; a favicon URL the page never declared is refused.
- **R3. Secrets stay with the person (anti-goal 3).** Vault commands have `Surfaces::UI` only; the script and MCP surfaces can't list, read or fill them. Revealing or copying a password requires the OS user-presence check (Touch ID or password). *Test:* every vault command run through the `Script` or `Mcp` surface returns `ErrorCode::SurfaceDenied`.
- **R4. Private means nothing on disk (anti-goal 4).** Events from a private tab carry `Persistence::Never`; the store's write API only accepts `Persisted<T>`, which can't be built from a private tab's event. Private tabs never appear on the script surface. *Test:* a session with private tabs writes no byte of their URLs or titles (scan the store files).
- **R5. Never crash (anti-goal 3).** The workspace deny lints; `Engine::execute` runs each command under `catch_unwind`; never `panic = "abort"`. **Every FFI callback** (objc2 delegates and blocks, WebView2 COM handlers, WPE callbacks, GPUI callbacks into our code) goes through one `emblem-sys-*::trampoline` helper that catches a panic and turns it into an `Internal` event. A panic must never unwind across FFI, because that aborts the process. `xtask verify[unsafe]` checks that every `extern` callback uses the helper. A page's content process crashing marks that tab Crashed with a Reload button: one automatic reload at most, never a loop (Search fixed exactly that loop). *Test:* a command that panics returns `ErrorCode::Internal` and the app keeps running; a fake engine reporting three crashes in a row triggers one reload, not three.
- **R6. New things are off until turned on.** Every feature beyond the core (F1–F11, F13, F15; updates are core and on) has a blueprint flag defaulting to `false` and a switch in Settings. This is Search's own rule, kept. *Test:* `commands-complete` checks that every flagged command's flag defaults off and has a Settings entry.
- **R7. Nothing fills itself.** The vault only *offers*; filling needs a click or keypress on that offer. *Test:* no code path from page-load events reaches `vault.fill` without a `UserGesture` token, a type that only the UI surface can construct.
- **R8. Unsafe lives in one place per OS.** `unsafe_code = "forbid"` everywhere except `emblem-sys-*` and `emblem-web-*`, where each `unsafe` block has a `// SAFETY:` comment. *Gate:* `xtask verify[unsafe]` checks the crate allow-list and the comments. This deviation is recorded as ADR-002 (section 5).
- **R9. A test run never touches a real profile.** Search once had a dev build overwrite a user's session. Any build from `target/`, and any run with `--world NAME`, gets its own profile folder, its own settings and its own engine data stores. The script socket is refused on a real profile unless the user switched it on, and it checks the peer's user id. *Test:* starting the app with `--world t1` opens nothing outside `Emblem (t1)/`; a debug build without `--world` runs as world `dev`.

---

## 5. How it gets made

### Decided by the owner

- **The name is Emblem**, with its own emblem as the icon **[owner]**.
- **All of our code is Rust** **[owner]**.
- **The UI is GPUI** **[owner]**.
- **The owner's architecture**, following talvyn-crm-archetype and talvyn-mesh, not Search's **[owner]**.
- **Performance comes first:** CPU and memory **[owner]**.
- **Search's features are the reference** for what it does **[owner]**.
- **No Servo, no Chromium-everywhere** **[owner]**.

### The designer's calls

**System engines behind a port, macOS first.** This is the only way to be light, compatible and cross-platform at once (section 3). **[call]**

**Architecture follows the owner's baseline** (talvyn-crm-archetype ADR-001 / talvyn-mesh). These parts carry over **[call]**:

- layered crates with allowed dependencies checked by `cargo xtask verify`;
- edition 2024, toolchain pinned to `1.99.0` (copied from talvyn-mesh), and the workspace deny lints copied verbatim (`unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `dbg_macro`, `as_conversions`);
- one `Command` trait and one registry; each command declares `ID`, `KIND` (Query / Action), `ACCESS`, `SURFACES`, `available()` and `examples()`;
- `Engine::execute` in a fixed order: look up → surface → access → availability (flags, capabilities) → parse → run under `catch_unwind` → apply events to state → hand persistent events to the writer → hand effects to ports;
- **no I/O in commands.** They return events and effects. `emblem-engine` applies effects through ports (`WebEngine`, `Vault`, `Net`, `Files`, `Notify`). This is Mesh's outbox rule adapted to a desktop app: a command can't half-happen;
- stable `ErrorCode`s, with messages translated in one place;
- CI with a single required `ci-ok` check, a pre-push hook, one devlog file per entry, and ADRs that outrank other docs;
- the owner owns the gate files (`xtask/**`, the lint tables, `clippy.toml`, `.github/**`).

**What doesn't carry over, and what replaces it [call]:**

| Baseline item | Why it doesn't fit | Replacement |
|---|---|---|
| Postgres, RLS, tenants, `TenantTx` | One person on one machine | **`redb`**, a pure-Rust embedded ACID store, one file per profile. `emblem-store` is the only `redb` user, and profile isolation is the store's type (`ProfileTx`), as `TenantTx` was. |
| axum / rmcp server surfaces | No server | Surfaces are `Ui`, `Script` (socket), `Mcp` (test driving), `Internal` |
| React + ts-rs | GPUI is the UI | GPUI views in `apps/emblem`, rendering engine snapshots |
| `unsafe_code = "forbid"` everywhere | OS and engine bindings need FFI | R8 and **ADR-002**: unsafe only in `emblem-sys-*` and `emblem-web-*`. This keeps what the rule protects (memory safety is audited in one place), because every other crate still forbids it. |
| `sqlx`-only-in-store | No SQL | `redb`-only-in-store; HTTP-only-in-`emblem-net` |

**Crate tree [call]:**

```text
crates/
  L0  emblem-primitives   typed ids (TabId, WindowId, SpaceId, ProfileId), SiteUrl, ErrorCode, Clock   (pure)
  L1  emblem-blueprint    settings schema + defaults, feature flags (default off), keymap, memory budgets   (pure)
  L2  emblem-domain       tabs (lifecycle, order, drop) < session < address (interpret, rank) < shield (lists → IR)
                          < curtain < history < bookmarks < downloads < vault (offers) < reader < crx < spaces   (pure)
  L3  emblem-store        the only redb user: ProfileTx, migrations, the debounced writer
  L4  emblem-engine       Command trait, Registry, Engine::execute, surfaces, capabilities, ports (traits only)
  L5  emblem-net          the only HTTP client; the R2 egress allow-list
  L5  emblem-web-wk       WebEngine for macOS: WKWebView, content rule lists, user scripts, extensions   (unsafe allowed)
  L5  emblem-web-wv2      WebEngine for Windows: WebView2                                                (unsafe allowed, P7)
  L5  emblem-web-wpe      WebEngine for Linux: WPE WebKit                                                (unsafe allowed, P8)
  L5  emblem-sys-mac      keychain, NSView hosting in GPUI windows, overlay windows, memory pressure, Touch ID  (unsafe allowed)
  L5  emblem-sys-win / emblem-sys-linux                                                                 (unsafe allowed, P7/P8)
  T   emblem-testkit      fake engine, fake clock, fake vault, panic hunt (dev-dependency only)
apps/
  emblem                  the GPUI app: views only, every action is Engine::execute
  emblem-bench            CLI on the script socket
  emblem-mcp              MCP server on the same socket, for agents testing a test world
xtask/                    verify: layers, purity, unsafe, egress, commands-complete; bench: the section 3 budgets
```

A crate may use only the crates above it. `gpui` is for `apps/emblem` and `emblem-sys-*` only. **L5 crates never depend on each other [call].** `emblem-engine` (L4) defines an opaque `SurfaceId` (a plain number, no pointer) for each page surface. `emblem-web-wk` keeps the real `NSView` behind that id, and `emblem-sys-mac` asks for it through a small trait the app hands it. `apps/emblem` wires the two together at startup. L0–L2 never use `tokio`, `redb`, `gpui` or any OS crate (`verify[purity]`).

**Threading [call]:** GPUI's main thread runs the UI and `Engine::execute` (commands are pure and fast). The store writer, `emblem-net` and file work run on a small background executor (GPUI's own, so no `tokio` runtime of our own unless `emblem-net` needs one). Nothing blocks the main thread on I/O.

**GPUI source [call]:** Zed's `gpui`, pinned to a git revision, with the child-view hosting and overlay windows written by us in `emblem-sys-mac`. GPUI Kit's `gpui-webview` and GPUI Box's `platform_view` are prior art to study, not dependencies. If upstream GPUI lacks a hook we need, the fallback is GPUI Kit's `gpui-pre` distribution, recorded as an ADR.

**License [call]:** Emblem's own code was first proprietary (`LicenseRef-Proprietary`, as talvyn-mesh); for the open-source release it is MIT (`LICENSE`, 2026-11-23; ADR-001 itself still says proprietary until the owner amends it). `THIRD_PARTY_NOTICES.md` keeps Office Commun's MIT copyright and permission notice, because behaviour and some algorithms are studied from Search; the name "Search" and its icon are never used. The rest of the notices are **generated**: `cargo deny` checks every dependency's licence in CI, and the notices file is built from that list. This covers MPL-2.0 (Stylo, for P9) and LGPL (WPE, linked dynamically, for P8).

**Signing, without an Apple developer account [owner: none yet; the rest is a call]:**
- **Builds are signed with a local self-signed code-signing identity**, created once in the owner's keychain (`xtask sign-setup`), not ad-hoc. An ad-hoc signature changes on every build, so macOS would ask again for keychain access after each rebuild. A fixed identity keeps the keychain items readable across builds.
- **Updates (F15) don't depend on Apple.** The feed and each ZIP are signed with Emblem's own ed25519 key (minisign format), and the updater checks that key and the checksum. The key's private half never enters the repo. When an Apple account exists, the Developer ID check is added on top.
- **Gatekeeper.** Without notarization, other Macs need right-click → Open on first launch. That's acceptable while the owner is the only user.
- **Not possible yet:** passkeys (the entitlement needs a team) and the data-protection keychain. Passwords use the login keychain, which works with the self-signed identity.

**Clearing data really clears it [call]:** `redb` keeps deleted data in free pages, so Clear History, removing a site's data, and deleting a profile all end with a `compact()` of that profile's file.

**Where the Chrome Web Store is concerned [call]:** like Search, CRX downloads present a Chrome `prodversion` to Google's update service, because the store has no other way in. This is a known terms-of-service exposure, and it's accepted for P6.

**ADRs to write in P1:** ADR-001 is this design. ADR-002 covers the unsafe crates (R8). ADR-003 is the store choice (`redb` over SQLite, to keep our stack Rust-only).

---

## 6. Build order

**[call]** The owner delegated the order.

| Phase | Builds | Done when |
|---|---|---|
| P0 Spike | A throwaway GPUI window hosting one `WKWebView` in a layout slot, plus a borderless overlay window above it | A page loads and scrolls; an overlay draws over the page and follows window moves and resizes; keyboard focus moves between a GPUI field and the page; **`⌘L` works while the page has focus** (through the menu key equivalent); Emblem's own memory is measured the §6 way |
| P1 Foundation | Repo scaffold with the owner's gates, CI and lints; L0–L4 skeleton; command registry; `emblem-testkit` fake engine; ADR-001/002/003; one window, one tab, the field (F3 without suggestions); the script socket (F13) | `cargo xtask verify` is green with layers, purity, unsafe, egress and commands-complete on; `emblem-bench --world test open/wait/text` works against the app |
| P2 First slice | F1 tab row, F2 lifecycle, F5 session, F3 history completion, F4 Shield, F6 private tabs | **The memory demo passes** (below) |
| P3 Daily driver | F7 Curtain, F8 history/bookmarks/downloads panels, F9 reading/find/PiP, F11 settings page, F15 updater (ed25519-signed feed, see "Signing") | The owner uses Emblem as their main browser for a week |
| P4 Passwords | F10 vault, Touch ID, import (Chrome family, Firefox, Arc, Safari export, Search). Passkeys only once an Apple developer account exists | Signs in to Google, GitHub and a bank site with saved accounts; no keychain prompt after a rebuild; R3/R7 tests green |
| P4b Passkeys (when the account exists) | Developer ID signing, notarization, the browser-passkey entitlement, passkeys | Signs in to a site with a passkey from the Mac's own sheet |
| P5 Spaces & more | F14 spaces, profiles, split view, multiple windows | Parity with Search's window features |
| P6 Extensions | F12 on macOS 15.4+ | 1Password, Bitwarden, Vimium C and Stylus install from the Chrome Web Store and work on their own. Linking 1Password or Bitwarden to their desktop apps isn't required: those apps check the browser's code signature, so linking depends on their vendors. |
| P7 Windows | `emblem-web-wv2`, `emblem-sys-win` | P2's demo passes on Windows 11 |
| P8 Linux | `emblem-web-wpe`, `emblem-sys-linux` | P2's demo passes on Fedora/Ubuntu (Wayland) |
| P9 Lite tabs | F16 Blitz experiment | An article in a lite tab uses ≤ 25 % of the memory of the same article in WebKit, and looks right |

### The first-slice demo (P2)

One person, one Mac, a fresh Emblem build:

1. Quit Emblem with 50 tabs open (a fixed list: news, docs, YouTube, Gmail, GitHub, Figma, …).
2. Launch it. The field is usable within 200 ms; only the front tab loads.
3. Browse 20 of the tabs with the bench script; leave them idle for 15 minutes.
4. `xtask bench` reports Emblem's process memory, total page-process memory, idle CPU, and blocked requests.
5. The same script runs on Safari and on Search.

**How it's measured [call]:**
- **Memory is `phys_footprint`** (what Activity Monitor shows as Memory), not RSS. It's read with `proc_pid_rusage` for every process whose *responsible* process is the browser under test.
- **"Emblem's own process"** is the main app process only.
- **"Total"** adds its WebContent, GPU and Networking processes.
- **Safari** is driven with `safaridriver`.
- **Search** is the installed release (from searchbrowser.app or Homebrew), with "Let a script drive Search" switched on and driven with its own `bench`. `repos/Search` itself is never built (§10).

**Pass criteria:**

- Emblem's own process is ≤ 60 MB, and idle CPU is 0 %;
- Emblem's total memory (app + pages) is lower than Safari's and Search's for the same script;
- Shield blocks ads before they load on the news sites (blocked-request count > 0, no ad frames in screenshots);
- a private tab's URLs appear nowhere in the profile folder;
- killing a page's content process shows one Reload, and the window keeps working.

---

## 7. What carries over from Search

**Behaviour carries over; code does not.** Every row is rewritten in Rust to the section 5 architecture. The paths point at Search (`repos/Search/Sources/Search/`), to read as a spec. **[call]**

| Concept | Becomes in Emblem | Read in Search |
|---|---|---|
| Lazy restore, sleep, its exemptions, memory-pressure timing | `domain::tabs::Lifecycle` + engine (F2, R1) | `Sleep.swift`, `Tab.swift:1450-1661`, `Session.swift` |
| Curated block list, YouTube player-ad strip, GPC, click IDs | `domain::shield`, `domain::clean_link` (F4) | `Shield.swift:45-75,144`, `YouTubeAds.swift`, `Privacy.swift`, `CleanLink.swift` |
| One field: interpret, fuzzy over bytes, site search with Tab, OpenSearch learning, keywords | `domain::address` (F3) | `Omnibox.swift`, `Fuzzy.swift`, `SiteSearch.swift`, `Keyword.swift`, `Engine.swift` |
| Registrable domain shown in ink, "Not secure", punycode | `domain::site_identity` + a bundled PSL (`psl` crate) | `AtRest.swift`, `Registrable.swift` |
| Hidden elements as per-host selectors at document start | `domain::curtain` (F7) | `Curtain.swift`, `Hidden.swift` |
| Reading mode's "most prose, fewest links" heuristic, markdown twins | `domain::reader` (F9) | `Reader.swift`, `Markdown.swift` |
| Find in an isolated world, "3 of 17" | engine script + GPUI pill (F9) | `PageFind.swift`, `Find.swift` |
| Offer-never-fill, exact site, http/https apart, 0.5 s click guard, 90 s clipboard | `domain::vault` + `Vault` port (F10, R3, R7) | `Vault.swift`, `Passwords.swift`, `Forms.swift`, `Accounts.swift` |
| Passkeys run by the browser itself (WebKit's conditional mediation can wedge the OS agent) | `emblem-sys-mac::passkeys` (F10) | `Passkeys.swift:1-35` |
| CRX3 fetch and signature check, permission diff on update, every extension hardening rule | `domain::crx` + `emblem-web-wk::extensions` (F12) | `Crx.swift`, `Extensions.swift`, `StoreRelay.swift`, CHANGELOG 1.0.3–1.0.5 |
| Missing `chrome.*` APIs answered natively | `emblem-web-wk::shims`, rewritten (F12) | `ExtensionShims.swift` (5.5k lines) |
| Pop-up gesture ledger, held background dialogs, crash recovery | engine + adapter checklist (section 3) | `PopupGesture.swift`, `Dialogs.swift:340-452` |
| Settings as a page, one search index, new features off and listed once in What's New | blueprint schema → generated Settings page (F11, R6) | `Settings.swift`, `SettingsIndex.swift`, `Prefs.swift:660-840`, `WhatsNew.swift` |
| Bench socket, ~250 verbs, flask tabs, test worlds; MCP server | `Script`/`Mcp` surfaces on the one registry; `emblem-bench`, `emblem-mcp` (F13, R9) | `Bench.swift`, `bench`, `bench-mcp`, `Store.swift:6-20,104-137` |
| Signed update feed, Developer ID check, apply on next launch | `emblem-net` + `emblem-sys-mac::update` (F15) | `Updater.swift` |
| Spaces with their own data stores, profiles, split view saved with the space | `domain::spaces`, `domain::split` (F14) | `Spaces.swift`, `Profiles.swift`, `Split.swift`, `PaneStage.swift` |
| Import from Chrome-family browsers, Firefox, Arc, Safari export | `domain::import` + `emblem-sys-mac::import` (P4) | `Import.swift`, `ImportArc.swift`, `ImportFile.swift` |

**Left behind [call]:**
- The AI add-on and the local llama.cpp engine (`AI*.swift`, `Engine/`). Search itself compiles them out (`AI.shipped = false`).
- Translation (needs Apple's Translation framework).
- AppleScript.
- The Apple Passwords bridge (an unofficial protocol, and its pairing is broken on macOS 27, issue #610).
- Dusk, Peek, the "Little" window, the swipe disc, autoscroll and text substitutions, until after parity. Each is optional and off in Search too.
- Search's file formats. Emblem uses its own store, so P4's importer reads Search's JSON files (`session.json`, `history.json`, `bookmarks.json`, `pins.json`, `spaces.json`) for anyone moving over.
- Search's open bugs, used as design inputs: favicons keyed by host *and* port (#413); pins kept in one place only (#750); history kept per space's sign-in store (#758).

---

## 8. Customisation

- **Settings and flags** live in the blueprint schema; the Settings page is generated from it (F11, R6).
- **Engines are ports:** a new engine is a new `emblem-web-*` crate implementing `WebEngine` plus its capability set.
- **OS services are ports:** `Vault`, `Notify`, `Files` and the overlay host.
- **Filter lists, search engines and site shortcuts** are data, not code.
- **Extensions** are F12.

---

## 9. Left to the builder

- Exact GPUI view decomposition and styling tokens (a light/dark pair for each colour, as Search's `Design.swift` does).
- The redb table layout and key encoding.
- The fuzzy matching algorithm for F3, as long as it forgives one-letter typos.
- The snapshot format for sleeping tabs (PNG or a raw downscaled bitmap).
- The socket protocol framing for F13 (newline-delimited JSON is fine).
- Whether `emblem-net` uses `reqwest` + `rustls` or a smaller client, within R2.

---

## 10. Heli

The workspace is a Heli linked project. `repos/emblem` is registered as `emblem` and `repos/Search` as `search`. Search is read-only: never edited, built or pushed from this workspace. Benchmarks use the installed Search release instead (§6). Heli's policies apply as written (pushes, releases, publishing and cross-repo writes need the owner's approval).

---

## 11. Open questions

One question is still open, and it blocks only P7. Everything else is decided.

- **Resolved: Apple developer account.** There is none yet **[owner, 2026-11-06]**. See "Signing" in §5. Passkeys move to P4b, which starts once an account exists.

1. **Is WebView2 acceptable on Windows, given it is Chromium?** The owner ruled out Chromium for memory. It is the only system engine Windows has. *Blocks:* P7. *Trade-off:* say yes and Windows works, but heavier than Mac. Say no and Emblem is Mac and Linux only, until Ladybird or Servo is good enough.
