# Emblem P5a: Spaces and Profiles Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development. Steps use checkbox syntax. Each builder gets its own brief in `repos/emblem/.superpowers/sdd/2026-11-17-emblem-p5-spaces-plan/` and reads this plan first.

**Goal:** Spaces (named sets of tabs and pins, switched from the foot of the sidebar like Zen, Arc and Search) and Profiles (separate sign-ins, history, bookmarks), behind one flag.

**Architecture:** A space is metadata plus a `Strip`; the current space's strip is `BrowserState.strip` (so the ~266 existing uses keep their meaning) and the others are *parked*. A profile is its own redb file in a subfolder and its own WebKit data store; switching profile swaps the whole state in place. Spaces are an L2 domain module (ADR-001 line 269); the app wires the files.

**Tech Stack:** Rust 1.99 edition 2024, GPUI, objc2, redb (only emblem-store), WKWebView.

**Spec:** the owner's request on 2026-11-17 ("Where is my Profile like zen, arc, dia, search have to?"), Search's `Spaces.swift` / `Profiles.swift` (read-only), `docs/decisions/ADR-001-emblem-design.md` F14, R1, R3, R4, R6, R9, ADR-003.

## Global Constraints

- R1: restore 50 tabs creates 1 page view; only the selected tab of the current space has a view; parked spaces' pins sleep at once, other parked tabs by the normal timer (15 min, `sleep_after_ms`).
- R3/R4: a private tab belongs to no space on disk and no profile; `Persisted::from_event` still returns `None` for it; private tabs keep `nonPersistentDataStore`; a script on a real world never sees them.
- R5: no panic; every FFI callback through `trampoline::guard`.
- R6: one flag `spaces`, default `false`, with a Settings switch; with it off the sidebar and menus render exactly as today.
- R9: every profile folder and WebKit store identifier is derived inside the world; test worlds never touch a real profile.
- ADR-003: one redb file per profile (`<world folder>/Profiles/<profile id>/emblem.redb`; Personal is the world's own file, nothing moves); deleting a profile compacts or removes its file; no profile column.
- Layers: engine commands name only `Persisted` and `Record` from the store; the app opens stores. No new crate, no new third-party dependency, no edit to a gate file. `unsafe` only in `emblem-sys-mac` / `emblem-web-wk` with `// SAFETY:`.
- Off-gate UI facts: the pinned GPUI rev has no popup-menu API; there is no NSMenu/NSAlert use; there are no SVG assets (glyphs and emoji are text).

## Decisions `[decided-by-agent]` (the owner said not to ask)

1. **Swap model.** `state.strip` is the current space's strip; `state.parked: BTreeMap<SpaceId, Strip>` holds the others. Switching swaps them. A tab id is found in either through `BrowserState::strip_holding(TabId)`. (A `Tab.space` field on one strip was rejected: forgetting one filter would make `closeOthers` close another space's tabs.)
2. **A space** = id, name (1..=40 chars, trimmed, no control chars), icon (one emoji from a curated 24, any single emoji accepted from a script), `shares_sign_ins` (default true). The first space is `SpaceId::FIRST`, named "Personal", icon 🏠, cannot be deleted. Emoji icons like Zen and Arc; no SF Symbols (GPUI draws none).
3. **A profile** = `ProfileId` (checked text `[a-z0-9-]{1,32}`: `personal`, then `p2`, `p3`...), name. Personal always exists. The registry lives in the world file (table `profiles`); each profile's spaces live in that profile's own file (table `spaces`). Settings stay global in the world file. Session, history, bookmarks, icons, downloads list, curtain are per profile. (Search shares icons and the downloads list; Emblem keeps them per profile because it is one file per profile.)
4. **WebKit stores.** `StoreKey::World` = today's store (the default store in the real world, the world's identifier store in a test world): Personal's shared-sign-in spaces. `StoreKey::Profile(id)` = `dataStoreForIdentifier(uuid_v5(world, "profile:<id>"))` for other profiles' shared-sign-in spaces. `StoreKey::Space(profile, space)` = its own identifier store for a "signed out" space. Private tabs unchanged.
5. **Profile switch is in place**: the engine destroys the leaving profile's views and persists, the app flushes the writer, opens (lazily, once) the target file, builds a state from it, hands it to the engine, which restores per R1. Refused with a notice while a private tab is open. If in-place swap proves impossible within the layers, the S3 builder reports and the fallback is a relaunch with a profile argument.
6. **Flag** `spaces` gates spaces and profiles together. Off: state still loads (one Personal space), nothing shows, space/profile commands answer `Unavailable`.
7. **Switching rules.** Leaving: the selected tab becomes Background; pins sleep at once unless exempt (audio, call, download, hold, keep-awake); the rest by the normal tick, which now also walks parked strips. Entering: the remembered selected tab, else the first non-pin, else a blank tab; wake it. New tabs open in the current space; external links in the current space.
8. **Delete a space:** the first space cannot be deleted. If current, enter the first space first. Its tabs close (not reopenable). A signed-out space's store is erased (`Effect::EraseStore`, retried: WebKit refuses while views use it); a shared-sign-in space erases nothing, and the confirmation text says exactly which. **Delete a profile:** Personal cannot; if current, switch to Personal first; remove its folder and its WebKit stores.
9. **Foot of the sidebar** (below the New tab row, Arc/Zen style): `[profile badge, only with 2+ profiles] [one emoji button per space, current one on a rounded wash] [+]`. Click enters; right-click or the badge opens a small GPUI popover menu (the sidebar is 180 to 420 wide; popovers stay inside it, so no native overlay is needed). Forms are popovers with the app's `TextInput`: New Space (name, icon grid, Signed in / Signed out, Cancel, Create), Rename, Delete confirm, New Profile, Rename Profile, Delete Profile. Top-tabs mode has no foot: spaces are reachable by menu and ⌃1 to ⌃9.
10. **Menus and keys.** ⌃1 to ⌃9 `space.enterIndex` (Search's). Tabs ▸ Space ▸ New Space…, Next Space, Previous Space, then one item per space (dynamic, ⌃N on the first nine). Tabs ▸ Move Tab to Space ▸ (dynamic). File ▸ Profile ▸ profiles with a check, New Profile…, Rename Profile…, Delete Profile… (the list only with 2+ profiles; New Profile… whenever the flag is on).
11. **Not in this wave:** swipe between spaces, per-space downloads folder, shared pins, multi-window `⌘N`, split view, space colours, a Settings page profile list, importing Search's spaces. Search's mistakes to avoid are recorded below.

## Search behaviour to copy (read-only reference `repos/Search/Sources/Search`)

- Spaces.swift: a new space's icon is the first palette icon not already used; names need not be unique; only the first nine get ⌃N. Space 1 is the profile's home and cannot be deleted. Switching writes the leaving session now, parks the row, remembers the active tab and the last space per profile; a deleted current space enters home first; deleting erases its session and pins; "Move to Space" appends the tab to the destination row without switching and rebuilds the view when the store differs.
- Profiles.swift: Personal always; a new profile gets a home space named after it with the house icon, shares the profile's store (signed out of everything); delete erases cookies, sign-ins, history and bookmarks, and never leaves the app without a window.
- Pitfalls Search fixed: home identified by id not position; deleted spaces coming back from stale rows; a moved pin kept only in the destination row (write it into the saved pins); pins in other spaces never sleeping (25 live pages); 300-tab space switch over 1 s (cache, no file re-read); folded groups unfolding; a delete text that claimed an erase that did not happen for sign-in-sharing spaces; downloading store blocking its own erase.

## Shared skeleton (Task 0; every stream codes against it, nobody renames it)

**emblem-primitives**
```rust
pub struct SpaceId(u64);            // stable across runs; not from IdGen; serde transparent; Copy, Ord, Hash, Display
impl SpaceId { pub const FIRST: SpaceId; pub const fn from_raw(n: u64) -> SpaceId; pub const fn get(self) -> u64;
               pub fn next_after(existing: impl IntoIterator<Item = SpaceId>) -> SpaceId /* max + 1, never 0, saturating */ }
pub struct ProfileId(/* checked text */);   // Clone, Eq, Ord, Hash, Display, serde as a string, validated on deserialize
impl ProfileId { pub fn personal() -> ProfileId; pub fn is_personal(&self) -> bool; pub fn parse(s: &str) -> Result<ProfileId, ProfileIdError>;
                 pub fn as_str(&self) -> &str; pub fn next_after<'a>(existing: impl IntoIterator<Item = &'a ProfileId>) -> ProfileId /* p<max+1> */ }
pub enum StoreKey { World, Profile(ProfileId), Space(ProfileId, SpaceId) }   // Clone, Eq, Hash, Debug
impl StoreKey { pub fn text(&self) -> String /* "world" | "profile:p2" | "space:p2:3": the input of the WebKit identifier */ }
```
**emblem-domain** `spaces.rs`, `profiles.rs`
```rust
pub const SPACE_ICONS: [&str; 24];  // 🏠 💼 🏢 💻 🧪 🛠 ✨ 🧠 💡 🎮 🏖 ☕ 🎵 🎬 🎨 📷 📚 🎓 🛒 ✈ 🏋 🌿 ❤ 🚀
pub struct Space { pub id: SpaceId, pub name: String, pub icon: String, pub shares_sign_ins: bool }  // Clone, Eq, Serialize, Deserialize
pub fn clean_name(raw: &str) -> Option<String>;        // trim, 1..=40 chars, no control chars
pub fn valid_icon(s: &str) -> bool;                    // exactly one grapheme cluster, <= 16 bytes, not whitespace/control
pub struct Spaces { /* private */ }
impl Spaces { pub fn from_parts(list: Vec<Space>, current: SpaceId) -> Spaces /* repairs: non-empty, FIRST present, current exists, names cleaned, ids unique */;
              pub fn list(&self) -> &[Space]; pub fn current(&self) -> SpaceId; pub fn current_space(&self) -> &Space;
              pub fn get(&self, id: SpaceId) -> Option<&Space>; pub fn index_of(&self, id: SpaceId) -> Option<usize>;
              pub fn several(&self) -> bool; pub fn next_icon(&self) -> &'static str /* first palette icon not in use */ }
impl Default for Spaces  // one space: FIRST, "Personal", 🏠, shares_sign_ins true
pub struct Profile { pub id: ProfileId, pub name: String }
pub struct Profiles { /* private */ }
impl Profiles { pub fn from_parts(list: Vec<Profile>, current: ProfileId) -> Profiles /* Personal always first and present */;
                pub fn list(&self) -> &[Profile]; pub fn current(&self) -> &ProfileId; pub fn current_profile(&self) -> &Profile;
                pub fn get(&self, id: &ProfileId) -> Option<&Profile>; pub fn several(&self) -> bool }
impl Default for Profiles  // Personal only
// BrowserState gains: pub spaces: Spaces, pub profiles: Profiles, pub parked: BTreeMap<SpaceId, Strip>;
//   pub fn strip_holding(&self, tab: TabId) -> Option<&Strip>; pub fn strip_holding_mut(&mut self, tab: TabId) -> Option<&mut Strip>  // current strip first, then parked
```
**Events** (all `Always` persistence unless S1 refines for private tabs; each placed in BOTH `Event::persistence` and `Persisted::from_event`, no `_` arm):
`SpaceAdded { space: Space }`, `SpaceRenamed { space: SpaceId, name: String }`, `SpaceIconSet { space: SpaceId, icon: String }`, `SpaceMoved { space: SpaceId, to: usize }`, `SpaceRemoved { space: SpaceId }`, `SpaceEntered { space: SpaceId }`, `TabMovedToSpace { tab: TabId, space: SpaceId }`, `ProfileAdded { profile: Profile }`, `ProfileRenamed { profile: ProfileId, name: String }`, `ProfileRemoved { profile: ProfileId }`, `ProfileSwitched { profile: ProfileId }`.
**Store**: `Record::Spaces(SpacesDoc { list: Vec<Space>, current: SpaceId })` in a new table `spaces` of the profile file; `Record::Profiles(ProfilesDoc { list: Vec<Profile>, current: ProfileId })` in a new table `profiles` of the world file; format stamp stays 1 (older builds ignore unknown tables); loaders tolerant (unparseable gives the default, as the other loaders do).
**Engine effects**: `CreateView { .., store: StoreKey }` (all 9 sites pass `StoreKey::World` for now), `EraseStore { key: StoreKey }`, `SwitchProfile { profile: ProfileId }`, `DeleteProfile { profile: ProfileId }`; web-wk, testkit fake and the app match them exhaustively (no-op until S2/S3).
**Engine commands** (ids and params are the contract; `Surfaces::UI | SCRIPT`, all gated by `flags.spaces` in `available`; `*.delete` refuse a script on a real world):
`space.new {name?, icon?, sharesSignIns?}` (creates and enters), `space.rename {space?, name}`, `space.setIcon {space?, icon}`, `space.move {space?, to}`, `space.delete {space?}`, `space.enter {space}`, `space.enterIndex {index: 1..=9}`, `space.next`, `space.prev`, `tab.moveToSpace {tab?, space}`, `profile.new {name}` (creates and switches), `profile.rename {profile?, name}`, `profile.switch {profile}`, `profile.delete {profile?}`. A missing `space`/`profile`/`tab` means the current one. New files `cmds/spaces.rs` and `cmds/profiles.rs` hold them (Task 0 creates both with an empty `all()` registered in `cmds::all()`).
**Blueprint**: flag `spaces` (default false, Settings switch with the text "Spaces and profiles: separate sets of tabs, and separate sign-ins, history and bookmarks").

## Tasks

### Task 0: the shared skeleton (blocking; one builder; branch `p5-base`, main checkout)
Everything under "Shared skeleton" above, with no behaviour: types, accessors, `from_parts` repairs, events with no-op `apply`, records and tables with loaders and snapshot writers, effect variants matched everywhere, empty command modules registered, the flag with its four `flags.rs` edits, and the Settings text. Tests: id parsing/next_after, `from_parts` repairs, icon/name validity, record round trip, an old profile (no `spaces` table) loads with the default, `StoreKey::text`. Deliverable: workspace compiles; `ci-local` quality gates pass; the sidebar is unchanged (flag off).

### Task 1 (S1): spaces behaviour (domain apply, engine, session)
Branch `p5-s1`. Files: `emblem-domain/src/{spaces,state,session,tabs/*}`, `emblem-store/src/{persisted,lib}` (spaces record only), `emblem-engine/src/{cmds/spaces,cmds/tab,cmds/tabs,lifecycle,cmds/mod}`. Implements the `Space*` and `TabMovedToSpace` events' `apply`, `space.*` and `tab.moveToSpace`, the swap, session capture/restore of all spaces (old single-strip sessions restore into the first space; the saved current space reopens), the parked-strip tick, pin sleep on leave, which `StoreKey` each tab's `CreateView` uses (from the current profile and space), `EraseStore` on delete, the notices ("Moved to X"), `strip_holding` in every tab-event apply and web-event handler. Tests per the Review Focus list below.

### Task 2 (S2): WebKit store routing
Branch `p5-s2`. Files: `emblem-web-wk/src/{config,lib,snapshot,popup}.rs` and its tests; `emblem-testkit` fake. A map `StoreKey` to `Retained<WKWebsiteDataStore>` (one per key, never two for the same key); identifiers `uuid_v5(world, key.text())` built from text (see `config.rs:93`); `World` keeps today's choice; the store a tab was created with is kept in its `Sleep` so a restored view gets the same one; pop-ups inherit the opener's; `EraseStore` removes by identifier after the views are gone with retries at 0, 3 and 15 s and once at the next launch (WebKit refuses while views use it). Live test (ignored suite): a cookie set in `Space` store A is not visible in store B or `World`; erase removes it.

### Task 3 (S3): profiles
Branch `p5-s3`. Files: `emblem-domain/src/profiles.rs` and the `Profile*` apply, `emblem-store/src/{lib,tables,persisted}` (profiles record, opening `Profiles/<id>/emblem.redb`, deleting it), `emblem-engine/src/cmds/profiles.rs` and a state-swap entry on `Engine`, `apps/emblem/src/wiring.rs` (+ `main.rs`): the app holds the world writer (settings, profiles registry) and the current profile writer (everything else), routes each `Record` by kind, flushes both on quit and on switch. Lazy open: a profile's file is opened on first use only. Profile switch refused with a notice while a private tab is open. Delete: `Effect::DeleteProfile` removes the folder and sends `EraseStore` for the profile and its signed-out spaces. Tests: records of one profile never land in another's file; switching restores that profile's spaces, tabs (1 view, R1), history and bookmarks; the world file's session is untouched by another profile's activity.

### Task 4 (S4): the foot of the sidebar
Branch `p5-s4`. Files: `apps/emblem/src/ui/{sidebar,popover,foot,space_forms}.rs` (new `foot.rs`, `popover.rs`, `space_forms.rs`), `ui/mod.rs`, `ui/window.rs` and `ui/peek_panel.rs` only where `Parts` is built, `ui/theme.rs`. Decision 9. A pure view model (`FootModel`) built from `BrowserState` and tested without a window (icons, current wash, badge only with 2+ profiles, hidden with the flag off). Generic popover menu (anchored to the foot, closes on outside click and Esc, keyboard Up/Down/Enter) that later serves tab context menus.

### Task 5 (S5): menus, keys and small commands
Branch `p5-s5`. Files: `apps/emblem/src/{menu,app}.rs`, `emblem-blueprint/src/keymap.rs`, `docs/emblem/search-menu-parity.md`. Decision 10: ⌃1 to ⌃9, the dynamic Space, Move Tab to Space and Profile submenus (rebuild with `cx.set_menus` only when the space or profile list changes), `unkeyed_by_design` entries, a pure test that every keymap accelerator is a menu item and the dynamic items' titles; update the parity table.

### Task 6: integration and review (controller)
Merge S1, S2, S3, S4, S5 into `p5` in that order; one integrator builder fixes seams and drives the app for real (menu clicks; keystrokes only with Emblem frontmost in the same call); three read-only reviewers (domain/engine, store/profile/web-wk, UI); `scripts/ci-local.sh`; bench daily; measurements; bundle; devlog.

## Review Focus (inputs the spec implies and no happy-path test would reach)

1. Deleting the current space, the space a pin or a playing tab lives in, and the last space: the app never ends with zero spaces or a selected tab in a missing space. Test: delete current, then restore the saved session.
2. A private tab across a space switch and across a profile switch: never on disk (scan both profile files), never in a saved session, profile switch refused while one is open, Move to Space refuses it.
3. Cookie isolation: a cookie set in profile A, space-signed-out B and the world store is invisible to the others; a profile's `Profiles/<id>` folder exists only inside the world folder (R9).
4. An old profile with a pre-spaces session and no `spaces` table opens as one Personal space with its tabs and selection intact; a newer-format file is still refused untouched.
5. 500 tabs spread over five spaces: switching creates at most one view, idle CPU stays flat, the parked pins sleep at once, ⌘1 to ⌘9 / ⌘W / Close Other Tabs / Reopen act on the current space only.
6. Rapid switching (space and profile) while pages load: titles, loading and audio events for a parked tab update that tab (via `strip_holding`) and never the current one.
7. Spaces flag off after being on: one flag flip must not lose the other spaces' tabs (they stay parked on disk and reappear when it is turned on again).
