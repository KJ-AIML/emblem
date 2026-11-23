# Emblem P4: Passwords (F10 without passkeys): Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: use superpowers:subagent-driven-development.
> - The ledger, the shared rules and one self-contained brief per task are in `repos/emblem/.superpowers/sdd/2026-11-23-emblem-p4-passwords-plan/`.
> - Every builder reads this plan first: the threat model, the decisions, the skeleton contract, and its own task.

**Goal:**
- Save a sign-in only after it worked.
- Offer saved accounts under the sign-in field, and never fill one by itself.
- Keep passwords in the macOS login keychain.
- Ask for Touch ID (or the Mac's password) to reveal or copy one.
- Give the person a Passwords page and a CSV import.
- With the `passwords` flag off, cost nothing.

**Done (ADR-001 roadmap row P4):**
- The person signs in to Google, GitHub and a bank site with saved accounts. Owner only: real credentials.
- No keychain prompt after a rebuild. Measured on a throwaway keychain, then confirmed by the owner.
- The R3 and R7 tests are green.
- The mutation checks in "Task M" each fail a test.

**Spec:**
- `docs/decisions/ADR-001-emblem-design.md`: F10, R3, R4, R6, R7, R9, "Signing", the porting rows for Vault and Import.
- `docs/decisions/ADR-005-vault-keychain.md`: **Proposed**, written with this plan as a NEW file for the owner. Task 0 commits it unchanged.
- `AGENTS.md`.
- Search's `Vault.swift`, `Forms.swift`, `Accounts.swift`, `Passwords.swift`, `Browser.swift:1060-1100,1195-1240` and `Tab.swift:1176-1300`. They are read-only and only the spec.

**Base: `main` AFTER P3e is merged.** The P3e controller ruled that P3e and P4 run in sequence: both skeletons touch `menu.rs`, `keymap.rs`, `flags.rs`, `cmds/mod.rs` and EXPECTED. At planning, `main` = `421a9e0` (P6 close-out) and P3e is under way on `p3e-base`. Task 0 starts from the commit the controller names, and re-reads the merged P3e menu bar (P3e moves to Search's menu order), keymap (P3e adds ⌥⌘I, ⌥⌘J and ⌥⌘C; ⌥⌘L must still be free: check it) and flags before writing. At P6:
- 2,623 tests passed, 124 ignored, 103 commands. The P3e plan says it will make 112 commands, so P4 adds 16 more.
- Bench: cold start 385 ms, idle CPU 0.071 %, footprint bimodal 75 / 90 MB, bundle 16.6 of 20 MB.

## Threat model (every builder and reviewer works from this)

**What we protect:**
- the passwords;
- which accounts exist for which site;
- the fact that a person typed a password into a given page;
- the R4 promise (private tabs leave nothing).

**A malicious page** (any origin, including a compromised same-origin page).

It cannot:
- see or post to our script message handler. The forms script and its handler live in a content world of their own, `EmblemVault`. The page's `window.webkit.messageHandlers` has no such name, and a post from the page world throws.
- read the forms script's variables or the held password. The hold lives in `emblem-web-wk` memory, never in the DOM or in the page world.
- see the list of saved accounts. It is a native overlay window above the page, not DOM.
- learn whether an account exists for the site before the person clicks one.
- trigger a fill. `vault.fill` needs a `UserGesture`, which only GPUI's input handler mints, and the engine checks all of these:
  - an offer is open for that tab;
  - the login is in that offer;
  - at least 500 ms have passed since the offer was shown or moved (the clickjack guard);
  - the tab is still on the offer's exact site;
  - the tab is not private.

  The script checks the origin once more when it writes.
- make us fill into another origin's page or a cross-origin frame. The script runs in the main frame only, and an offer closes on every commit.
- call any `vault.*` command. There is no script surface for them, and a page never reaches `Engine::execute`.
- make a password leave the Mac. Copying is `currentHostOnly`, marked concealed and transient, and cleared after 90 s.

It can:
- shape the DOM so that our script thinks there is a sign-in. The result is a list of that exact site's own accounts, shown and never filled.
- fake a "sign-in worked". The result is a save prompt for what was typed into that page's own password box; saving still needs a click.
- read the values after the person picked an account. This is inherent to any password manager, and it is why matching is exact-site.
- spam focus and submit events. The handler drops what fails validation and anything above 20 messages a second per view.
- move a field under the cursor. The 500 ms guard re-arms whenever the offer moves.

**A network attacker on http.** An account saved from `https://` is never offered on `http://`, and the reverse is true too. A save on http shows "Not secure" in the prompt.

**A script-socket or MCP client** (a test world, or a real world with "Let a script drive Emblem" on):
- Every `vault.*` command is `Surfaces::UI` or `Surfaces::INTERNAL`. `Registry::build` refuses a `vault.*` command on SCRIPT, so the `commands-complete` gate fails the build.
- `window.probe` shows non-secret vault facts in a test world only: is an offer open, where, how many rows; is a prompt open, where. In a real world it shows none.
- No script command takes caller-written JavaScript. The `Emblem` world that `page.text`, find and eval use is not the `EmblemVault` world.
- `page.text` and `page.screenshot` refuse internal pages, which include `emblem://passwords`. This is a review item; Task 0 adds a test.

**Another app or a local user with the disk** (stolen disk, backup, Time Machine):
- The passwords are in the login keychain, encrypted under the login password. The keychain file may keep item attributes (server, account, label) readable. Assume the site and username list is visible.
- Emblem's redb file holds only the "Never" sites (hosts).
- WebKit's sleeping-tab `interactionState` (which may hold form values) stays in memory only. Review item: no `Persisted` record carries it.
- Swap is encrypted by macOS.

**A crash report, log or panic message:**
- `Secret` (L0) has a `Debug` that prints `Secret(<redacted>)`. It has no `Serialize`, no `Clone` and no `Display`.
- `Username` prints `Username(<redacted>)`.
- Log lines and errors carry `OSStatus` numbers and ids, never a site and username pair, a username, or a password.
- Secrets are short-lived (read, used, dropped) and zeroed on drop as a best effort. This is not a guarantee: a register or a freed page may hold one at the moment of a crash. Core dumps are off by default on macOS.

**The test and debug world must never touch:**
- the login keychain (test worlds use a file keychain in the world folder, or memory; unit tests use the fake vault);
- the real Touch ID sheet (`EMBLEM_TEST_AUTH`, default deny);
- the person's clipboard (a private named pasteboard);
- Search's keychain items, or the "Chrome Safe Storage" item;
- the owner's real profile. R9 as ever.

The fake vault is for tests only: it lives in `emblem-testkit`, a dev-dependency, and the app cannot name it.

**Out of scope:**
- A compromised Emblem binary, or root on the Mac.
- A malicious extension (there are none yet; WebKit extensions get worlds of their own).
- Keyloggers.
- Passkeys (P4b).

## Decisions `[decided-by-agent]` (the owner said not to ask)

1. **Where secrets live.** One `kSecClassInternetPassword` item per sign-in in the login keychain, as in Search and ADR-001. Its attributes:
   - server = host;
   - port, when not the default;
   - protocol HTTP or HTTPS;
   - authentication type HTML form;
   - account = username (may be empty: Search's lesson);
   - label `Emblem`;
   - comment = last used, in Unix seconds.

   Every query carries the label. A list asks for attributes only; one secret is read per call. Emblem's store holds only the "Never" sites. **Refused:**
   - an own encrypted store with a keychain-held key (that is ADR-005's contingency B);
   - the data-protection keychain (needs an entitlement with a team id);
   - `SecAccessControl` user presence (needs the data-protection keychain).
2. **No prompt after a rebuild.** The default access list trusts the creator's designated requirement. That requirement is stable under the fixed self-signed identity and changes with ad-hoc (cdhash) signing.
   - **Not verifiable without running:** the partition list for a team-less signature.
   - Task I measures it on a throwaway keychain with a throwaway identity, if `codesign --keychain` accepts one. The owner confirms it on the real one.
   - Fallbacks: ADR-005 B (one wrapping key) or C (a free Apple ID's "Apple Development" certificate, which has a team id).
   - Fact: the owner has **0** code-signing identities today. Creating the identity is owner item 1.
3. **Worlds (R9):**
   - The real world uses the login keychain.
   - Every test world (`--world`, `dev`, the bench bundle) uses a file keychain at `<world folder>/vault/emblem-test.keychain-db`. It is made with a fixed throwaway password, searched only through `kSecMatchSearchList` / `kSecUseKeychain`, and never shows a prompt (`kSecUseAuthenticationUIFail`).
   - If Stream A finds that creating or opening it changes `security list-keychains -d user`, the test world uses `MemoryVault` instead. Either way it never falls back to the login keychain.
   - Touch ID in a test world comes from `EMBLEM_TEST_AUTH=allow|deny`, read at launch, default deny.
   - The clipboard in a test world is a named pasteboard `app.emblem.test.<world>`.
4. **Touch ID.**
   - `LAContext` with `deviceOwnerAuthentication` (Touch ID, watch, or the login password) is asked for every reveal and every copy, with no reuse window.
   - A Mac that cannot evaluate the policy (no login password) is refused. This is stricter than Search; R3 is literal.
   - Reached through `objc2` on the runtime class plus a framework link, so there is no new crate. The reply block runs through `trampoline::guard` (R5).
   - Filling needs no Touch ID (as Search and Safari do), only the gesture.
5. **Secrets never enter the engine.** Engine state, events, effects, command params, replies, `window.probe`, notices and logs carry only `LoginId`, `HoldId` and `PadId`.
   - A page-sent password stays in `emblem-web-wk` as a hold. It lives at most 5 min and goes on answer, tab close, a flag off, or a private tab.
   - A password the person types in the Passwords page stays in an app-side pad.
   - The app resolves these ids on a background thread and hands secrets straight to the keychain, pasteboard, reveal view or fill. A username is a `Username`: it is allowed in state and the UI, with a redacted `Debug`.
6. **Offer, never fill (R7).**
   - `vault.fill` is `Access::Gesture` and UI only, with the five engine checks of the threat model.
   - The script fills through `HTMLInputElement.prototype.value`'s native setter and fires `input` and `change`, so React-style forms see it.
   - It fills the username only if that box is empty, always the password, and never a `new-password` box.
   - A first-step name box gets the username only.
   - Each pick touches the item's last-used time.
7. **Exact site.** `Site` = (scheme http|https, lowercase ASCII host without a leading `www.` and a trailing dot, port when not the default).
   - The **exact** group is the same `Site`.
   - The **siblings** group (a second, labelled group, offered only when the field is clearly a sign-in's, `wide`) is the same scheme `https`, the same port, and the same registrable domain by the bundled PSL, with neither host an IP literal or `localhost`.
   - http and https never mix, in either direction.
   - Rows are ordered by last used, newest first.
   - **Refused:**
     - host-only matching (the `accounts.example.com` vs `example.com` sign-ins break);
     - registrable-only matching (Search's `wide:false` lesson: a Gmail account offered in a cloud console's project field).
8. **Frames.** The forms script runs in the main frame only (`forMainFrameOnly: true`). Same-origin iframes are a follow-up; cross-origin frames are never offered or saved.
9. **Save only after it worked.** A pure tracker over the engine clock, ported from Search's `Tab.sentSignIn` and `settleSignIn`:
   - **Hold:** a submit (submit event, Enter in the pair, or a click on a button near it) holds (site at send time, username, hold).
   - **Check:** within 45 s, a new main-frame document committed, or the form gone in place for 1.5 s, triggers a check, which asks the script whether a password box is still on the page.
   - **Settle:** no box means it worked: prompt. A box still there means refused or a second step: keep waiting until 45 s, then drop.
   - **Second step:** a first-step name, kept per tab for 5 min and for the same registrable domain only, is the username of a password-only second step.
   - **Suppressed:** a "Never" site gives nothing.
   - **Already saved:** the same (site, username) already saved is compared off-screen (the app reads it with `kSecUseAuthenticationUIFail`, constant-time compare).
     - Equal: no prompt, only the last-used time is touched.
     - Different or unreadable: "Update password?".
10. **Save prompt.** A bar at the top of the page card (the held-dialog banner's pattern):
    - It reads "Save password for **user** on **site**?" with Save (Update) / Not now / Never for this site, and a "Not secure" line on http.
    - Save and Never need a gesture.
    - It belongs to its tab and its hold: answer, close or expiry removes both.
11. **The forms script.**
    - **World and handler:** `crates/emblem-web-wk/src/forms.js` (an `include_str!`), in the world `EmblemVault`, at document end, in the main frame, with a handler of the same world only (`emblemVault`). It is installed only for a view that is not private and only while the flag is on. Turning the flag off removes the handler from every live view and adds nothing to new ones; turning it on applies to new views and to a live view's next document.
    - **Heuristics:** ported from Search's `Forms.swift`: `pair()`, `judge()`, first-step names, "looks like a sign-in" for `wide`, the native setter.
    - **Messages:** focus is said once a frame, only on change, and never on every scroll frame (Search measured 3.7 s on long chats). The MutationObserver is debounced 250 ms. Typing tracking is out (that is the sleeper's own script).
    - **Validation:** web-wk validates every message:
      - kind in a fixed list;
      - types exact;
      - username at most 256 chars, password at most 4,096 bytes, both non-control;
      - rect finite, inside 0..=100,000 pt;
      - at most 20 messages a second per view;
      - the posting frame is the main frame (`frameInfo.isMainFrame`);
      - the page URL is http or https.

      Anything else is dropped silently.
12. **Private tabs (R4): three walls.** Each is tested on its own and each is a Task M mutation:
    - web-wk installs nothing in a private view;
    - the engine drops every vault web event from a private tab;
    - every vault command refuses a private tab.
13. **R3, structurally.**
    - `Registry::build` returns an error for any command whose entity is `vault` with `Surface::Script` in its surfaces.
    - The EXPECTED table lists every `vault.*` as UI or Internal.
    - A test runs each UI vault command through `Call::script()` and expects `SurfaceDenied`.
    - No `vault.*ForTest` command exists: the drive uses UI clicks and the test-world probe.
14. **Flag `passwords`** (blueprint), default `false`. Its Settings text: "Passwords: offer to save sign-ins and offer saved accounts under sign-in fields (kept in your Mac's keychain)". With it off:
    - no script and no handler;
    - not one keychain or LocalAuthentication call (a fake-vault counter test);
    - `vault.*` answer `Unavailable`.

    The Passwords page opens and shows only the switch and one line.
15. **The index.** The saved accounts' metadata (`LoginId`, `Site`, `Username`, last used) is loaded into `BrowserState.vault.index` lazily, the first time it is needed (a sign-in field focused, the Passwords page opened, a sign-in sent): `Effect::VaultLoadIndex`, answered by the internal `vault.indexLoaded`. It is reloaded after every write and dropped when the flag goes off. Nothing happens at launch.
16. **One vault per world**, shared by all profiles (as Search). A per-profile vault is refused for now: it needs a profile attribute on items, and is recorded as a follow-up.
17. **Clipboard.** Copying a password needs the gesture and Touch ID.
    - The pasteboard is prepared `currentHostOnly` (no Universal Clipboard) and gets the string plus `org.nspasteboard.ConcealedType` and `org.nspasteboard.TransientType`.
    - The app keeps the change count and runs one one-shot timer at 90 s, which clears only if the count is unchanged. No copy, no timer.
    - Copying a username is a normal copy.
18. **Reveal.** 15 s, then hidden. The secret lives only in the Passwords page's view state and goes when the page goes. The row always shows ten dots when hidden (Search: never the length).
19. **Passwords page** `emblem://passwords`:
    - It opens with ⌥⌘L or the App menu's "Passwords…", after Settings (Search's place and key).
    - It offers: list by site, search (site or username, case-insensitive), Add, Edit (site, username, password), Delete (confirm, Cancel is the default), "Remove N shown…" (confirm), Show (Touch ID, 15 s), Copy password (Touch ID), Copy username, the "Never saved for" list with Remove, Import…, and a count.
    - It is drawn from the index. Secrets come only through reveal and copy.
20. **Import: CSV and Search's keychain.**
    - **Formats:** one pure parser (domain) with header aliases (Search's list, extended) covers:
      - Chromium family (`name,url,username,password[,note]`: Chrome, Edge, Brave, Arc, Dia, Vivaldi, Opera);
      - Firefox (`url,username,password,httpRealm,formActionOrigin,guid,timeCreated,timeLastUsed,timePasswordChanged`; `timeLastUsed` in ms);
      - Safari and the Passwords app (`Title,URL,Username,Password,Notes,OTPAuth`);
      - Bitwarden (`login_uri,login_username,login_password`);
      - 1Password and generic (`url|website|site`, `username|user|email|login`, `password`).
    - **Encoding:** a UTF-8 BOM is stripped; UTF-16 with a BOM is accepted; any other non-UTF-8 is refused with a sentence.
    - **Caps:** 16 MiB, 50,000 rows, url 2,048 bytes, username 512, password 4,096.
    - **Rows:**
      - `android://` and every non-http(s) URL are skipped as "not a website";
      - credentials inside the URL are stripped;
      - an http row is kept as http.
    - **Duplicates:**
      - in the file, the first wins;
      - an already-saved (site, username) is **kept, never overwritten** ("already saved");
      - importing the same file twice adds 0.
    - **Report:** "N passwords imported", then "M skipped: K already saved, J no address, …" and "F couldn't be written to the keychain". Then: "The file still holds your passwords in plain text. Move it to the Trash now", with a button (`NSWorkspace recycle`).
    - **Search's keychain:** items labelled `Search` (attributes listed with no prompt, then each secret read with the system's own per-item prompt). Explicit, owner-run only. Agents test it on a throwaway keychain.
    - **Refused for P4:**
      - Chromium `Login Data` direct read (another app's keychain secret, a SQLite reader that is not in the tree, a process or crate for it);
      - Firefox `key4.db` (ASN.1, 3DES, primary passwords);
      - Safari ZIP (the person unzips it; the Finder does that);
      - Search's `bookmarks.json`, `history.json` and session files (not passwords; a separate import phase).
21. **Passkeys.** The capability `passkeys` stays `false`, and nothing passkey-shaped is shown. With the flag on, the page-world shim from Search's `Forms.withoutPasskeys` hides `PublicKeyCredential` (unless an extension claims `navigator.credentials`), so sites go straight to the password and never strand the person or start WebKit's conditional mediation. It is the only page-world script and holds no secret.
22. **The cost.**
    - **Flag off:** no script, no handler, no keychain, no timer, no index.
    - **Flag on:**
      - the script is at most 16 KB of source;
      - no `requestAnimationFrame` unless a sign-in field has the caret and the page scrolls;
      - the offer overlay exists only while open;
      - at most one one-shot timer per pending sign-in, and one per copy.
    - **Budgets** (checked in Task I):
      - flag off: cold start within noise of 385 ms, idle CPU within noise of 0.071 %, footprint modes unchanged, bundle growth at most 0.3 MB;
      - flag on with an idle sign-in page: idle CPU at most +0.02 points, app footprint at most +2 MB.
23. **No new third-party crate.**
    - `objc2-security` (in the tree) gains the features `SecItem`, `SecKeychain`, `SecBase`.
    - `objc2-core-foundation` (in the tree) becomes a workspace dependency of `emblem-sys-mac`.
    - LocalAuthentication goes through the `objc2` runtime.
    - NSPasteboard and NSWorkspace go through `objc2-app-kit`, which is already a dependency.
    - Deprecated `SecKeychain*` calls appear only in the test-world file-keychain module, under `#[allow(deprecated, reason = "...")]`.
24. **Menus and keys.**
    - The App menu gets "Passwords…" ⌥⌘L (`page.open {"page":"passwords"}`).
    - The keymap gets `cmd-alt-l`, which is free today.
    - The offer list is mouse-driven in P4. Keyboard selection (the page holds the keyboard) is not done; see "NOT done".
25. **Logging.** No username, password, hold or site+username pair in any log, error, notice or effect `Debug`. Errors name an `OSStatus` and an id.

## Skeleton contract (Task 0 builds it; every stream codes against it; nobody renames it)

**L0 `emblem-primitives`: `src/secret.rs` (new)**
```rust
pub struct Secret(String);              // NOT Clone/Serialize/Deserialize/Display; Debug = "Secret(<redacted>)"
impl Secret { pub fn new(s: String) -> Secret; pub fn expose(&self) -> &str; pub fn len(&self) -> usize;
              pub fn is_empty(&self) -> bool; pub fn same_as(&self, other: &Secret) -> bool /* constant time over max len */ }
impl Drop for Secret { /* take the String, into_bytes, fill(0), black_box: best effort, documented */ }
pub struct Username(String);            // Clone, Eq, Ord, Hash, Serialize/Deserialize transparent, JsonSchema; Debug = "Username(<redacted>)"
impl Username { pub fn new(s: &str) -> Option<Username> /* <= 512 bytes, no control chars, trimmed */; pub fn as_str(&self) -> &str; pub fn is_empty(&self) -> bool }
pub struct LoginId(u64); pub struct HoldId(u64); pub struct PadId(u64);   // Copy, Ord, Hash, serde transparent, JsonSchema, Display
pub enum SecretRef { Hold(HoldId), Pad(PadId) }                           // Copy, serde tagged camelCase
```
**L1 `emblem-blueprint`:**
- `flags.rs`: the flag `passwords`, wired in all four places as `spaces` is (field, stored, `all()`, `fields()`), with the decision 14 text.
- `keymap.rs`: `with("page.open", "cmd-alt-l", r#"{"page":"passwords"}"#)` in the App group.

**L2 `emblem-domain`: `src/vault/{mod,site,offers,signin,import,manage,clip}.rs` (new)**
```rust
pub enum Scheme { Http, Https }
pub struct Site { /* scheme, host, port: Option<u16> */ }   // Clone, Eq, Ord, Hash, Serialize/Deserialize as its text, JsonSchema
impl Site { pub fn of_url(url: &SiteUrl) -> Option<Site>; pub fn parse(text: &str) -> Option<Site> /* import/edit text */;
            pub fn text(&self) -> String /* "https://example.com", "http://127.0.0.1:8123" */; pub fn host(&self) -> &str;
            pub fn port(&self) -> Option<u16>; pub fn is_clear(&self) -> bool; pub fn registrable(&self) -> Option<String> }
pub struct Kept { pub id: LoginId, pub site: Site, pub user: Username, pub last_used_s: Option<u64> }   // Clone, Eq, serde
pub enum FieldKind { Password, Username, FirstStepName }                                  // serde camelCase
pub struct PageRect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }                     // points, page view's top-left
pub struct Offers { pub exact: Vec<LoginId>, pub siblings: Vec<LoginId> }
pub fn offers(page: &Site, kind: FieldKind, wide: bool, kept: &[Kept]) -> Offers;
pub struct OfferShown { pub tab: TabId, pub site: Site, pub kind: FieldKind, pub rect: PageRect, pub offers: Offers, pub shown_at: Millis }
pub struct SavePrompt { pub tab: TabId, pub site: Site, pub user: Username, pub hold: HoldId, pub update_of: Option<LoginId>, pub shown_at: Millis }
pub enum PromptAnswer { Save, NotNow, Never }
pub struct VaultState { pub index: Option<Vec<Kept>>, pub offer: Option<OfferShown>, pub prompt: Option<SavePrompt>,
                        pub never: BTreeSet<String> /* Site::text */, pub signin: signin::Tracker,
                        pub pending_field: Option<(TabId, Site, FieldKind, bool, PageRect)> /* a focus waiting for the index */,
                        pub last_import: Option<import::ImportReport> }   // in BrowserState as `vault`
pub mod signin { pub struct Tracker; pub enum Step { Nothing, Check { tab: TabId, hold: HoldId }, Prompt(SavePrompt), Compare { hold: HoldId, login: LoginId }, Drop { hold: HoldId } }
                 /* Tracker::{on_sent, on_first_step, on_committed, on_forms_gone, on_checked, on_compared, on_tab_closed, expire}: each -> Vec<Step> */ }
pub mod import { pub struct ImportRow { pub site: Site, pub user: Username, pub password: Secret, pub last_used_s: Option<u64> } // not Clone
                 pub enum CsvFormat { Chromium, Firefox, Safari, Bitwarden, Generic }
                 pub enum Skip { NotAWebsite, NoAddress, NoPassword, TooLong, Malformed, DuplicateInFile, AlreadySaved }
                 pub struct Parsed { pub format: CsvFormat, pub rows: Vec<ImportRow>, pub skipped: BTreeMap<Skip, usize> }
                 pub enum ImportError { TooBig, NotText, NoHeader, MissingColumns }
                 pub fn parse_csv(bytes: &[u8]) -> Result<Parsed, ImportError>;
                 pub fn plan(parsed: Parsed, kept: &[Kept]) -> Parsed /* AlreadySaved and DuplicateInFile moved to skipped */;
                 pub struct ImportReport { pub format: Option<CsvFormat>, pub added: usize, pub skipped: BTreeMap<Skip, usize>, pub failed: usize, pub plaintext_file: bool }
                 pub const MAX_IMPORT_BYTES: usize = 16 << 20; pub const MAX_IMPORT_ROWS: usize = 50_000; }
pub mod manage { pub fn filter(kept: &[Kept], query: &str) -> Vec<LoginId>; pub fn by_site(kept: &[Kept]) -> Vec<(Site, Vec<LoginId>)> }
pub mod clip { pub struct ClipGuard { pub change_count: i64, pub due: Millis } pub fn should_clear(g: &ClipGuard, now_count: i64, now: Millis) -> bool }
pub const CLICK_GUARD_MS: u64 = 500; pub const CLIP_CLEAR_MS: u64 = 90_000; pub const REVEAL_MS: u64 = 15_000;
pub const SENT_WINDOW_MS: u64 = 45_000; pub const SETTLE_MS: u64 = 1_500; pub const FIRST_STEP_MS: u64 = 300_000; pub const HOLD_MAX_MS: u64 = 300_000;
```
- Task 0 bodies are inert: `offers` returns empty, `parse_csv` returns `Err(NoHeader)`, the tracker returns `vec![]`, `should_clear` returns `false`.
- `InternalPage::Passwords` (`"passwords"`) is added in `internal.rs`.

**Events** (`events.rs`), placed in BOTH `Event::persistence` and `Persisted::from_event`, with no `_` arm:

| Event | Persistence |
|---|---|
| `VaultIndexLoaded { entries: Vec<Kept> }` | Never |
| `VaultOfferShown { offer: OfferShown }` | Never |
| `VaultOfferClosed { tab }` | Never |
| `VaultSignIn { tracker: signin::Tracker }` (the whole tracker after a step, as other documents are replaced whole; `Tracker` is `Clone`, `Eq`, serde, and holds no secret: tab, `Site`, `Username`, `HoldId`, times) | Never |
| `VaultPromptShown { prompt: SavePrompt }` | Never |
| `VaultPromptClosed { tab }` | Never |
| `VaultNeverAdded { site: String }` | Always: `Record::VaultNever` |
| `VaultNeverRemoved { site: String }` | Always: `Record::VaultNever` |
| `VaultOff` (the flag went off: drop index, offer, prompt, tracker) | Never |

Task 0 `apply` bodies: store or clear the field and nothing more. The tracker logic is Stream B's.

**L3 `emblem-store`:**
- `Record::VaultNever(VaultNeverDoc { sites: Vec<String> })` in a new table `vault_never` of the **world** file. Format stamp unchanged, tolerant loader.
- The world writer routes it (`apps/emblem/src/wiring.rs`, the P5 routing).

**L4 `emblem-engine`:**
- **`effects.rs`**, each matched exhaustively in web-wk (`Ok(None)`), the testkit fake and the app:
  - `VaultLoadIndex`
  - `VaultFill { tab, site: Site, login: LoginId, name_only: bool }`
  - `VaultCheckSignIn { tab, hold }`
  - `VaultCompare { hold, login }`
  - `VaultSave { secret: SecretRef, site: Site, user: Username, replace: Option<LoginId> }`
  - `VaultDropHold { hold }`
  - `VaultDropPad { pad }`
  - `VaultReveal { login }`
  - `VaultCopyPassword { login, clear_after_ms: u64 }`
  - `VaultEdit { login, site: Site, user: Username, secret: Option<SecretRef> }`
  - `VaultDelete { logins: Vec<LoginId> }`
  - `VaultImport { source: ImportSource /* Csv | SearchKeychain */ }`
  - `VaultTrashFile`
  - `SetFormsEnabled { on: bool }`

  No field holds a secret.
- **`ports.rs`:**
  - `WebEvent` variants (all with `deny_unknown_fields`, as the others):
    - `SignInField { tab, page: SiteUrl, kind: FieldKind, wide: bool, rect: PageRect }`
    - `SignInFieldLeft { tab }`
    - `SignInSent { tab, page: SiteUrl, user: Username, hold: HoldId }`
    - `SignInName { tab, page: SiteUrl, user: Username }`
    - `SignInFormsGone { tab }`
    - `SignInChecked { tab, hold, password_box: bool }`
  - `Capabilities` gains `sign_in_forms: bool` and `passkeys: bool` (always false).
  - App-side port traits, which the engine never calls (the app and the testkit implement them):
```rust
pub enum VaultError { NotFound, Denied, WouldPrompt, Unavailable, Os(i32) }      // Debug shows no user data
pub struct KeptItem { pub site: Site, pub user: Username, pub last_used_s: Option<u64> }
pub trait VaultStore: Send + Sync { fn list(&self) -> Result<Vec<KeptItem>, VaultError>;
    fn read(&self, site: &Site, user: &Username) -> Result<Secret, VaultError>;
    fn read_quiet(&self, site: &Site, user: &Username) -> Result<Secret, VaultError> /* never prompts */;
    fn save(&self, site: &Site, user: &Username, secret: &Secret, last_used_s: Option<u64>) -> Result<(), VaultError> /* update or add */;
    fn touch(&self, site: &Site, user: &Username, at_s: u64) -> Result<(), VaultError>;
    fn delete(&self, site: &Site, user: &Username) -> Result<(), VaultError>; }
pub trait Authenticator: Send + Sync { fn prove(&self, reason: &str, done: Box<dyn FnOnce(bool) + Send>); }
pub trait SecretBoard: Send { fn put(&mut self, s: &Secret) -> Result<i64, VaultError>; fn change_count(&self) -> i64; fn clear_if_unchanged(&mut self, count: i64) -> bool; }
```
- **`registry.rs`:** `Registry::build` refuses (a new `RegistryError` variant) any `vault.*` whose surfaces contain `Surface::Script`, with a test.
- **`cmds/vault.rs`** (new, in `cmds::all()`): every command below, registered with its final constants and `available` (flag `passwords` on, plus `capabilities.sign_in_forms` for `fill`). Run bodies answer `Unavailable` ("not built yet"). Examples answer `Err(Unavailable)` (the flag is off in the default state). Stream B rewrites the examples.

| id | kind | access | surfaces |
|---|---|---|---|
| `vault.fill {tab?, login}` | Action | Gesture | UI |
| `vault.closeOffer {tab?}` | Action | Open | UI |
| `vault.answerPrompt {tab?, answer: "save"\|"notNow"\|"never"}` | Action | Gesture | UI |
| `vault.removeNever {site}` | Action | Gesture | UI |
| `vault.load {}` | Action | Open | UI |
| `vault.reveal {login}` | Action | Gesture | UI |
| `vault.copyPassword {login}` | Action | Gesture | UI |
| `vault.copyUsername {login}` | Action | Gesture | UI |
| `vault.add {site, user, pad}` | Action | Gesture | UI |
| `vault.edit {login, site?, user?, pad?}` | Action | Gesture | UI |
| `vault.delete {logins}` | Action | Gesture | UI |
| `vault.import {source: "csv"\|"search"}` | Action | Gesture | UI |
| `vault.indexLoaded {entries}` | Action | Open | INTERNAL |
| `vault.compared {hold, same}` | Action | Open | INTERNAL |
| `vault.imported {report}` | Action | Open | INTERNAL |
| `vault.expire {}` | Action | Open | INTERNAL |

  That is 16 commands: P3e's count plus 16 (128 if P3e lands at 112).
- `cmds/tab.rs` routes the six `SignIn*` web events to `vault::on_web_event(ctx, ev)`; the stub ignores them.
- `page.open` accepts `passwords`.
- `tests/cmds.rs`: the 16 EXPECTED rows, plus `vault_commands_are_never_on_the_script_surface` (each UI vault command through `Call::script()` → `SurfaceDenied`) and `page_text_and_screenshot_refuse_internal_pages`.

**T `emblem-testkit`:** `src/fake_vault.rs` (complete, not a stub):
- `FakeVault: VaultStore` (in memory, call counters per method, a switch that makes every call fail with a chosen `VaultError`);
- `FakeAuth: Authenticator` (answer allow/deny, counter);
- `FakeBoard: SecretBoard` (contents, change count, `bump()` to simulate another copy).

`fake_web.rs` gives the new effects `Ok(None)`, and helpers to build the six web events.

**L5 `emblem-web-wk`:**
- `src/forms.rs` (new): `pub const WORLD: &str = "EmblemVault"; pub const HANDLER: &str = "emblemVault";`.
- `src/forms.js`: an empty IIFE.
- `WkEngine` methods, Task 0 versions returning `Err(WebError::new("not built yet"))` or doing nothing:
  - `pub fn set_forms_enabled(&mut self, on: bool)`
  - `pub fn vault_fill(&self, tab: TabId, site: &Site, user: &Username, secret: Option<&Secret>, done: Box<dyn FnOnce(bool)>) -> Result<(), WebError>` (`None` = name only)
  - `pub fn vault_with_hold<R>(&self, hold: HoldId, f: impl FnOnce(&Secret) -> R) -> Option<R>`
  - `pub fn vault_drop_hold(&mut self, hold: HoldId)`
- The vault effects arms in `apply` (`Ok(None)`; `SetFormsEnabled` calls `set_forms_enabled`).

**L5 `emblem-sys-mac`:**
- `src/keychain.rs`: `pub enum Location { Login { label: String }, File { path: PathBuf, label: String } }`, `pub struct Keychain`, `open(Location) -> Result<Keychain, KeychainError>`, `list`, `read(.., quiet: bool)`, `save`, `touch`, `delete`, `list_foreign(label: &str)` (the Search import), each returning `Err(Unavailable)`.
- `src/auth.rs`: `pub fn prove(reason: &str, done: impl FnOnce(AuthResult) + 'static)`, `pub enum AuthResult { Allowed, Denied, NotPossible }`.
- `src/pasteboard.rs`: `pub enum Board { General, Named(String) }`, `put_concealed(board, &Secret) -> Result<i64, ..>`, `change_count(board) -> i64`, `clear_if_unchanged(board, count) -> bool`, `put_text(board, &str)`.
- `src/trash.rs`: `pub fn recycle(path: &Path, done: impl FnOnce(bool) + 'static)`.
- `Cargo.toml`: the `[dependencies]` lines only (`objc2-security`, `objc2-core-foundation`); the lint tables stay untouched. The root `Cargo.toml` `[workspace.dependencies]` widens the `objc2-security` features. The lint tables there stay untouched too.

**apps/emblem:**
- `src/vault/{mod,backend,effects,pad,clip,reveal,import}.rs` (new) with inert bodies.
  - `backend::for_world(world, folder) -> VaultBackend { store: Box<dyn VaultStore>, auth: Box<dyn Authenticator>, board: Box<dyn SecretBoard> }`: Task 0 returns an in-memory store, deny auth and a memory board for every world.
  - `effects::run(effect, &mut VaultCtx)` is called from `wiring.rs` for every `Vault*` effect.
- `wiring.rs`: those arms, `Record::VaultNever` to the world writer, and `SetFormsEnabled` forwarded on flag change.
- `ui/pages/passwords.rs`: the page placeholder (title and the switch line).
- `ui/offer_list.rs` and `ui/save_prompt.rs`: empty views mounted where the find bar and dialog banner are mounted, drawing nothing.
- `menu.rs`: App menu "Passwords…" ⌥⌘L.
- `pages/mod.rs`: the route.

**Docs:** `docs/decisions/ADR-005-vault-keychain.md`, already written (Proposed). Task 0 commits it unchanged.

## Tasks

### Task 0: the skeleton (blocking; one builder; main checkout, branch `p4-base` from `main` after P3e is merged)
**Scope:** everything in "Skeleton contract", with no behaviour. The app looks and behaves exactly as at P6 with the flag off, and also with it on, apart from the empty Passwords page.

**Tests:**
- `Secret` and `Username` `Debug` print no content (a property loop over 200 generated strings);
- `Secret` is not `Clone`, `Serialize` or `Display` (`compile_fail` doctests);
- id serde;
- `Site` serde as text (an inert test that only round-trips);
- the flag defaults off, with its Settings entry;
- `Record::VaultNever` round trip, and an old world file without the table loads;
- the registry refuses a SCRIPT `vault.*` (a test-only spec);
- the EXPECTED rows, plus the two new cmds tests;
- every new effect is matched (compiles);
- `page.open {page:"passwords"}` opens the internal page.

**Deliverables:** `ci-local` quality gates pass, and the command count grows by exactly 16.

**Brief:** `task-p4-0-skeleton-brief.md`.

### Stream A: the keeper (keychain, Touch ID, clipboard, Passwords page, import I/O)
**Worktree:** `repos/emblem-wt-p4a`, branch `p4-a`.

**Owns:**
- `crates/emblem-sys-mac/src/{keychain,keychain_file,auth,pasteboard,trash,search_import}.rs` and `lib.rs` (mod lines);
- `crates/emblem-sys-mac/tests/vault.rs` (new, `harness = false`, ignored live suite; its `[[test]]` entry in that `Cargo.toml`);
- `apps/emblem/src/vault/*.rs`;
- `apps/emblem/src/ui/pages/passwords.rs`;
- the app's vault tests.

**Builds:**
- **Keychain:** decisions 1 to 3, 17, 18, 19, and 20's I/O half.
  - `Keychain` over `SecItem*` with the item shape of decision 1, `Location::File` for test worlds (decision 3, with the search-list check and the `MemoryVault` fallback, the evidence in the devlog), and `read(quiet)` using `kSecUseAuthenticationUIFail`.
- **Auth, pasteboard, trash:** `auth::prove` (LAContext, decision 4), the pasteboard (decision 17), `trash::recycle`.
- **App side:** the app's `backend::for_world` (real world: the login keychain, `auth::prove`, the general board; test worlds: file keychain or memory, `EMBLEM_TEST_AUTH`, a named board), `effects::run` for every vault effect, run on GPUI's background executor, with replies into the engine through the internal commands. Specifically:
  - load the index (assigning `LoginId`s, kept in a map for this run);
  - fill: read the secret, then `WkEngine::vault_fill`, then `touch`;
  - compare: `vault_with_hold` plus `read_quiet` plus `same_as`;
  - save, edit (add new, then delete old for a site or username change), delete;
  - reveal (auth, read, `reveal::Shown` for 15 s);
  - copy (auth, read, board, a one-shot 90 s clear through `clip::should_clear`);
  - import: picker (`NSOpenPanel` through the existing file-picker path; CSV only), read at most 16 MiB, `import::parse_csv` plus `plan` from Stream B's domain module (call it; until B merges, test with the Task 0 inert functions and a local fixture), write, `vault.imported`, then the Trash offer;
  - the Search keychain import (`list_foreign("Search")`, then a per-item read; agents test it only on a throwaway keychain).
- **Passwords page:** decision 19, the GPUI page with the P5/P6 card and confirm patterns, keyboard-reachable buttons, and Cancel as the default for destructive actions.

**Tests first:**
- app tests with the testkit fakes:
  - every reveal and copy calls `FakeAuth` first, and a deny reads nothing (FakeVault read counter 0);
  - copy, then 90 s, clears; a `bump()` before 90 s does not clear;
  - with the flag off, zero calls on every fake after a full launch-and-browse flow;
  - an import twice adds 0;
  - an edit keeps the secret when no pad is given;
  - holds and pads are dropped after use;
  - `for_world(Test)` never yields `Location::Login`;
- the live suite (`--ignored`, a throwaway file keychain in a temp dir, deleted by exact path at the end):
  - round trip;
  - attributes listed without secrets;
  - a label filter (an item with another label is never returned or changed);
  - quiet read of an item another code made gives `WouldPrompt`, not a prompt;
  - `security list-keychains -d user` is unchanged before and after;
  - concealed types present on a named pasteboard, cleared on schedule.

**Never:** the login keychain, the general pasteboard, the real Touch ID sheet.

**Brief:** `task-p4-a-brief.md`.

### Stream B: the rules (domain and engine)
**Worktree:** `repos/emblem-wt-p4b`, branch `p4-b`.

**Owns:**
- `crates/emblem-domain/src/vault/*.rs`;
- the vault arms of `apply` in `crates/emblem-domain/src/state.rs`, and nothing else there;
- `crates/emblem-engine/src/cmds/vault.rs`;
- the vault part of `window.probe` in `crates/emblem-engine/src/cmds/window.rs` (test world only);
- `crates/emblem-engine/tests/vault.rs` (new);
- the examples in EXPECTED-adjacent tests, only if a command's examples change.

**Builds:** decisions 5 to 9, 12 (engine wall), 13, 14, 15, and 20's pure half.
- `Site` (IDNA via `url`; `www.`, port, scheme; IP and `localhost` detection; PSL registrable through `site_identity`);
- `offers`;
- the tracker;
- `parse_csv` and `plan`;
- `manage`;
- `clip::should_clear`;
- every command body:
  - `vault.fill`'s five checks;
  - `answerPrompt` → `VaultSave` or `VaultDropHold` or `VaultNeverAdded`;
  - `reveal`, `copy`, `edit`, `delete`, `import` as effects;
  - `load` and `indexLoaded`;
  - `expire` through a one-shot `Effect::Timer`, as `update.check` does;
  - flag off → `VaultOff` plus `SetFormsEnabled{false}`;
- `on_web_event`:
  - private tab → nothing;
  - an index not loaded → `VaultLoadIndex`, and the offer is computed when it comes;
  - an offer closes on `Committed`, `SignInFieldLeft`, tab switch or tab close;
- the probe facts.

**Tests first:**
- property tests (a seeded generator in the test file, no new crate; at least 2,000 cases each):
  - offers never cross scheme, port or registrable domain;
  - IP and `localhost` get exact only;
  - siblings only when https and `wide`;
  - offers ⊆ kept;
  - order by last used;
  - `parse_csv` never panics on arbitrary bytes;
  - CSV written by a test writer parses back identically (quotes, commas, newlines, BOM, CRLF, UTF-16);
  - `plan` is idempotent;
- unit tests: every Skip reason, all five header families, caps;
- engine tests:
  - fill without a gesture → `GestureRequired`;
  - fill before 500 ms, after a commit, on another site, on a private tab, with a login not in the offer → refused;
  - save prompt only after `SignInChecked{password_box:false}` within 45 s;
  - no prompt on a "Never" site;
  - same password → `VaultCompare`, then no prompt;
  - first-step name carried to a second step on the same registrable domain only, within 5 min;
  - private tab events → no state change, no effect;
  - flag off → `Unavailable` and no effect;
  - no command output, effect `Debug` or `window.probe` JSON contains a test username or password string;
  - the probe shows vault facts in a test world only.

**Brief:** `task-p4-b-brief.md`.

### Stream C: the page side (forms script, handler, fill, offer list, save prompt)
**Worktree:** `repos/emblem-wt-p4c`, branch `p4-c`.

**Owns:**
- `crates/emblem-web-wk/src/{forms.rs,forms.js,passkeys_off.js}`;
- the vault-related lines in `crates/emblem-web-wk/src/{lib.rs,config.rs,delegates.rs}` (installing the script per view; web-wk has no other stream);
- `crates/emblem-web-wk/tests/wk.rs` (the new live tests and the loopback sign-in fixtures);
- `apps/emblem/src/ui/{offer_list,save_prompt}.rs`;
- the one mount line each in `apps/emblem/src/ui/{window,page_slot}.rs` if Task 0's mount needs a parameter.

**Builds:** decisions 6 (script half), 8, 10, 11, 12 (web-wk wall) and 21.
- the port of Search's `Forms.swift` heuristics;
- the hold table (`HoldId` → `Secret`, 5 min, dropped on tab close, navigation away from the site, flag off);
- message validation;
- `vault_fill` through `callAsyncJavaScript:arguments:inFrame:inContentWorld:` with the user, the password and the expected origin as **arguments**, never inside the script text;
- `SignInChecked` through an isolated-world call;
- page zoom applied to rects;
- the offer list as a native overlay window, as the suggestions overlay is:
  - 240 to 360 pt wide, under the field, following scroll;
  - rows: letter mark, username (or "No username"), site;
  - an exact group, then a labelled siblings group;
  - a footer "From your keychain";
  - a click runs `vault.fill` with `Call::ui_with_gesture()`;
  - Esc or a click outside runs `vault.closeOffer`;
- the save prompt bar.

**Tests first:**
- pure tests of the validator (every malformed message dropped, the rate cap) and of the overlay geometry (clamped to the page view);
- the live suite on loopback fixtures (sign-in form, first-step name page, new-password page, search box, chat composer, React-style controlled input, form removed in place):
  - the page world cannot see `emblemVault` (a post throws);
  - `verdict` matches Search's for each fixture;
  - fill writes into the React fixture and fires `input`;
  - fill refuses when `location.origin` changed;
  - no script in a private view and with the flag off;
  - `SignInSent` and `SignInChecked` come in order;
  - a 3,000-word streaming page stays under 1 s of script time;
  - `PublicKeyCredential` is undefined with the flag on and present with it off.

**Brief:** `task-p4-c-brief.md`.

### Task I: integration and measurement (controller plus one integrator)
1. **Merge.** Merge B, A, C into `p4` (from `p4-base`), in that order, and fix the seams:
   - A's import calls B's real `parse_csv` and `plan`;
   - A's fill calls C's `vault_fill`;
   - C's overlay reads B's `OfferShown`;
   - the probe rects match the overlay.
2. **Tests.** `cargo test --workspace --locked --no-fail-fast`, the web-wk live suite and A's live suite (`--ignored`), and `scripts/ci-local.sh`.
3. **Real-app drive in a test world** (`--world t4i<pid>`, built from `target/`, Emblem only, loopback only, fake credentials). A loopback fixture server is written under `/tmp/emblem-p4i/` (Python `http.server`, outside the repo). It serves `127.0.0.1:<p1>` and `127.0.0.1:<p2>`:
   - `/signin` has a username, a password and a submit;
   - the page fills its own boxes with `t4-user` / `Throwaway-Pass-1` from its own script, then submits after 1 s (no System Events typing: the owner's input source is Thai);
   - POST `/signin` with the right pair returns a page without a password box; a wrong pair returns the form again;
   - `/step1` and `/step2` are a first-step pair;
   - `/new` has a new-password form;
   - `/frame` has a cross-origin iframe sign-in.

   Drive, with screenshots (`screencapture -l <Emblem window id>`) and the probe:
   - **Flag:** turn it on with `settings.setForTest`.
   - **Saving:**
     - sign in, and the prompt appears;
     - click Save (System Events click at the probe's rect, with Emblem frontmost confirmed in the same osascript call);
     - a wrong password gives no prompt;
     - a "Never" site gives no prompt;
     - the second port gets no offer (port apart);
     - `localhost` vs `127.0.0.1` get no offer (host apart).
   - **Offering:** reload, focus the field (the page autofocuses it), the offer appears (probe), click a row, the page shows "Signed in as t4-user" (`page.text`).
   - **Not offered:**
     - an http/https split (unit-tested only: no loopback TLS);
     - a private tab gets no offer and no prompt;
     - the cross-origin iframe gets no offer;
     - the new-password form gets no offer.
   - **Passwords page:**
     - Show with `EMBLEM_TEST_AUTH=allow` (screenshot shows the throwaway password) and `deny` (stays dots);
     - Copy (named pasteboard, cleared after 90 s: probe or a log line in the test world);
     - Edit, Delete;
     - Import a fixture CSV twice (the second adds 0) and see the report.
   - **Persistence:** the world folder contains no password bytes: grep the world folder for `Throwaway-Pass-1` and expect none. The file keychain is binary and encrypted, so the grep must also find nothing there.
   - **Flag off:** no script in a new page (probe), the Passwords page shows the switch.
4. **The rebuild measurement** (decision 2). If `codesign --keychain` accepts a throwaway self-signed identity in a throwaway keychain (made with `openssl` and `security import` into that file only; never `list-keychains -s`, never the login keychain):
   - bundle, save in a test world, change one line, re-bundle with the same identity, `read_quiet` the item: success means no prompt;
   - repeat with ad-hoc signing (expected `WouldPrompt`) as the control.

   If codesign refuses, record it and leave the measurement to the owner (owner item 2).
5. **Bench.** `cargo xtask bench daily` on a quiet machine with the flag off, compared with P6 (385 ms / 0.071 % / 75 and 90 MB / 16.6 MB). Then one run with the flag on, on the idle sign-in fixture (idle CPU from the bench's sampler, footprint), against decision 22's budgets. Then `cargo xtask bundle`, and the size.

### Task R: independent security review (read-only; two reviewers in parallel, after Task I's merge)
Each gets the threat model, the decisions, and `review-p4-brief.md`; neither gets the builders' devlogs until it has written its findings.
- **R-vault:**
  - `Secret`, `Username`, the ids;
  - `emblem-sys-mac` keychain, auth, pasteboard, trash, search_import;
  - `apps/emblem/src/vault/*`;
  - the engine's vault commands, registry and probe;
  - the store record;
  - every place a secret could reach `Debug`, a log, JSON, a reply, the disk or another thread longer than needed;
  - the test-world isolation.
- **R-page:**
  - `forms.js`, `passkeys_off.js`, `forms.rs` (validation, holds, fill arguments, world and handler names);
  - private-view and flag paths;
  - the offer overlay and save prompt (gesture minting only in input handlers, the 500 ms guard, focus hand-back);
  - what a hostile page can do with DOM shapes, event floods, navigation races, `document.domain`, `about:blank` or `data:` frames, and a forged `isTrusted`.

Findings are ranked blocker, high, medium, low. The controller rules each (FIX or ACCEPT) in `progress.md`.

### Task M: the mutation checks (integrator, in a scratch worktree `repos/emblem-wt-p4m` from `p4`, nothing committed)
Each mutation is applied alone. The named test must FAIL. Then revert. Record each as one line (mutation, test, failed yes/no) in `checklist-p4-m.md`. A survivor is a high finding.

| # | Mutation | Must be killed by |
|---|---|---|
| 1 | `offers`: ignore the scheme | B property test (http/https apart) |
| 2 | `offers`: ignore the port | B property test |
| 3 | `offers`: exact group by registrable domain instead of the site | B property test |
| 4 | `offers`: siblings allowed on http, or for IP hosts | B property test |
| 5 | `vault.fill` `ACCESS = Access::Open` | B engine test (GestureRequired) |
| 6 | `vault.fill`: drop the 500 ms guard | B engine test |
| 7 | `vault.fill`: drop the "tab still on the offer's site" check | B engine test |
| 8 | Offer not closed on `Committed` | B engine test |
| 9 | `forms.js`: drop the origin re-check in `fill` | C live test (origin changed) |
| 10 | Engine: accept vault web events from a private tab | B engine test |
| 11 | web-wk: install the forms script in a private view | C live test, and C's pure `scripts_for(private, flag)` test |
| 12 | `vault.answerPrompt`: allowed for a private tab | B engine test |
| 13 | Clipboard: clear timer 0 ms or 9 s instead of 90 s | A app test |
| 14 | Clipboard: clear without the change-count check | A app test (`bump()`) |
| 15 | Copy: concealed type not set | A live test |
| 16 | Reveal or copy: skip `Authenticator::prove` | A app test (FakeAuth counter, deny reads nothing) |
| 17 | A `vault.*` command gains `Surfaces::SCRIPT` | registry test, the EXPECTED test and the gate `commands-complete` |
| 18 | Tracker: prompt on `SignInSent` without `SignInChecked{false}` | B engine test |
| 19 | Tracker: prompt when `password_box: true` | B engine test |
| 20 | Tracker: no 45 s limit | B engine test (fake clock) |
| 21 | "Never" site ignored | B engine test |
| 22 | `Secret`'s `Debug` prints the content | Task 0 test |
| 23 | `for_world(Test)` returns the login keychain | A app test |
| 24 | Flag off still installs the script or calls the store | C pure test, and A's zero-call test |
| 25 | Import: an already-saved row overwrites | B `plan` test and A's import-twice test |
| 26 | Handler: accept a message from a non-main frame | C validator test |

### Task F: fixes (one builder, after the R rulings and the M survivors), then a final pass of Task I's steps 2, 3 (short), 5. Then hand `p4` to the owner.

## Review Focus (inputs the spec implies and no happy-path test reaches)
1. A page that navigates between the offer showing and the click, through `history.pushState` (no commit) or a same-document change. The site check uses the tab's current URL, and the script re-checks `location`.
2. A sign-in whose success page is on another host (an SSO redirect, as `accounts.google.com` → `mail.google.com`): the save is for the site at send time, never the landing site.
3. Two tabs on the same site, one private: nothing from the private one, ever (prompt, offer, first-step name, hold).
4. Closing the tab, switching profile or space, turning the flag off, or quitting while a prompt or a reveal is up: every hold, pad and revealed secret is dropped, and no timer is left.
5. A keychain prompt in the real world (an item from another build): the read happens off the main thread and the window never freezes. A Deny gives "The keychain refused it" and no retry loop.
6. An import of a 16 MiB CSV with 50,000 rows: off the main thread, cancellable by closing the page, counts exact, the UI stays responsive.
7. A hostile CSV (formula cells such as `=HYPERLINK(...)`, NUL bytes, 1 MB fields, a `javascript:` URL, an IDN homograph host): rejected or stored as text, and never evaluated.
8. Idle cost with the flag on: no rAF loop, no observer storm on a long streaming chat, no timer when nothing is pending.

## NOT done in P4, and why
- **Passkeys:** P4b. They need a team, the restricted entitlement and a profile.
- **Chromium and Firefox direct profile import, the Safari ZIP, Search's JSON bookmarks, history and session:** see decision 20. A later import phase.
- **Same-origin iframe sign-ins:** decision 8, a follow-up.
- **Keyboard selection in the offer list:** the page holds the keyboard. It needs a key path through the page's container view. A follow-up.
- **A per-profile vault:** decision 16.
- **Password generation, breach or reuse warnings, TOTP, notes, an "Ask Touch ID before filling" option, a Touch ID reuse window:** not in Search's parity row, and each is a later switch.
- **The Apple Passwords bridge:** ADR-001 leaves it behind.
- **Windows and Linux vaults:** P7 and P8.

## Owner-only items
1. **Create the self-signed code-signing identity:** `cargo xtask sign-setup` prints the steps. None exists today (`security find-identity -v -p codesigning` → 0). Without it, the P4 done criterion "no prompt after a rebuild" cannot hold.
2. **Confirm the rebuild behaviour on the real login keychain:** bundle with the identity, save a password, rebuild, open, and see that there is no prompt. If there is one, choose ADR-005 B or C.
3. **Accept or reject ADR-005 (Proposed).**
4. **The real sign-ins:** Google, GitHub and a bank, with the flag on, in the real world, on a signed build. Touch ID reveal and copy for real.
5. **Import:** from the Search keychain (each item prompts; "Always Allow" or "Allow" is the owner's choice) and from real CSV exports. Then move the CSV files to the Trash.
6. **Merge `p4` into `main`.**
