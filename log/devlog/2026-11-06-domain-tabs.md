# 2026-11-06: emblem-domain, tab strip and lifecycle (R1)

The first content of `emblem-domain` (L2): tabs, the strip, the lifecycle state machine, events and `BrowserState`. Task 6 of the P0 to P2 plan. Pure: no IO, no wall clock, no threads; time comes in as `Millis`.

## What landed

- **`Tab`** (`tabs/mod.rs`): `id, url, title, pinned, origin: TabOrigin::{User, Bench}, private, life, surface, last_used, hold`. `Life::{Record, Active, Background, Sleeping, Crashed { auto_reloaded }}`, `Hold { audio, form_dirty, keep_awake }`. `Tab::persistence()` is `Never` for a private or a bench tab (R4), else `Always`. `Persistence::{Always, Never}` lives in the crate root (`persistence.rs`). All of it is `Serialize + Deserialize`.
- **`Strip`** (`tabs/strip.rs`): `insert_after_selected`, `close`, `reopen`, `move_to`, `pin` (and `unpin`), `select`, `select_index`, `select_next`/`select_prev`, plus `get`, `find`, `position`, `touch`. Pinned tabs stay first through every method. The closed list holds 20 (`CLOSED_CAP`).
- **`lifecycle`** (`tabs/lifecycle.rs`): `Pressure::{Normal, Warning, Critical}` (re-exported at the crate root), `Transition::{Sleep, Wake}`, `tick` and `on_select`. `tick` takes the Background tabs sorted by `last_used` (stable, so oldest first), skips the selected tab, any hold and any host in `keep_awake_hosts`, and sleeps a tab once `now - last_used >= threshold` (`sleep_after_ms`; `pressure_warning_ms` under Warning; 0 under Critical). A `now` before `last_used` is skipped.
- **`Event`** (`events.rs`) and **`BrowserState`** (`state.rs`): the twelve events and `apply`. `BrowserState` has `strip, settings, ids, pressure` and the two flags the app sets before the engine starts, `world_is_test` and `kill_for_test` (both `false` by default). `Event::persistence(&self, &BrowserState)`.
- **Dependencies**: `emblem-primitives`, `emblem-blueprint`, `serde`; `serde_json` for tests. `cargo xtask verify` layers and purity gates pass.

## Numbers

- 62 unit tests in `emblem-domain`: `tabs` 7, `tabs::strip` 21, `tabs::lifecycle` 17, `events` 7, `state` 10 (60 before fix round 1). The brief's 12 are all there under their names, plus the rest. RED first with `todo!()` stubs: 51 of 60 failed (the 9 that passed are data-only checks: serde of `Tab`, `Life` names, `Hold::any`, `host`, `Pressure`), then GREEN. Four mutations were tried and each is caught (`>=` to `>` in `tick`, dropping the selected check, Critical threshold not 0, no pin clamp on insert).
- `scripts/ci-local.sh`: exit 0.

## Decided by agent

- `[decided-by-agent]` **`select` does the Active/Background half of a switch, `on_select` the rest.** `Strip::select(id)` steps the old selection from `Active` to `Background` and the new one from `Background` to `Active`. A `Record`, `Sleeping` or `Crashed` tab keeps its life until the engine wakes it: `on_select` returns `Wake` for those three and nothing for `Active` or `Background`. `Transition::target_life(selected)` gives the life after the engine has done it (`Wake` is `Active` for the selected tab, `Background` for any other). After that, exactly one tab is `Active`, the selected one. Between `select` and the engine's `TabLife`, no tab is `Active`: that is the one moment a tab on screen has no view, and it is as short as creating a view. `prev` in `on_select` is unused for now (the brief's signature).
- `[decided-by-agent]` **`select_index` counts from 1**, as the keymap says (`cmd-3` selects tab 3): 1 to 8 are positions, 9 is the last tab, 0 is no tab. The brief's `fifty_restored_tabs_one_active` says "select index 0"; with 9 meaning last, that cannot be 0-based, so the test selects number 1 (the first tab). A separate test pins that 0 selects nothing.
- `[decided-by-agent]` **`TabSelected` carries `at: Millis`.** `last_used` must be set when a tab is left, or a tab on screen for two hours would be 2 hours idle the moment the person switches away and would sleep at the next tick. `apply` stamps both the tab that was left and the new one. Strictly, the brief had `TabSelected(TabId)`.
- `[decided-by-agent]` **`TabLife` carries `surface: Option<SurfaceId>`.** Task 12 maps `CreateView`'s `SurfaceId` into the state "via `Event::TabLife`", and the brief's `{id, life}` had no room for it. `Some` records a new view; `None` keeps the existing surface while the life has a view and clears it when the life has none (Record, Sleeping, Crashed). `apply` also normalises a life with a view by the selection (fix round 1): the selected tab becomes `Active`, any other `Background`. Without that, a late `TabLife Active` for a tab the person has already left would leave two `Active` tabs, and `tick` (which only looks at `Background`) would never sleep the stale one. `Sleeping`, `Record` and `Crashed` are taken as stated.
- `[decided-by-agent]` **`Visited` carries `tab: TabId`** (per ruling 6), and `apply` is a no-op until Task 8 adds `History`.
- `[decided-by-agent]` **`Event::persistence` fails closed.** A tab event is judged by the tab in `strip.tabs`, else in `strip.closed` (the engine applies first and asks after, so a just-closed tab has to be found); an event about an unknown tab is `Never`.
- `[decided-by-agent]` **Private and bench tabs are not kept in the closed list.** `reopen` therefore never brings back a private tab, and no list in the state holds a private URL after the tab is closed. `Strip` is not `Serialize` for the same reason.
- `[decided-by-agent]` **`closed` is `Vec<ClosedTab { tab, index }>`**, not `Vec<Tab>`, because `reopen_restores_position` needs the index. A closed tab is stored as `Record`, no surface, no holds. `reopen` selects the tab it brings back (as other browsers do) and clamps the index into the pinned or unpinned part.
- `[decided-by-agent]` **A reopen through events is `TabOpened` + `TabMoved` + `TabSelected`**, since there is no `TabReopened` in the brief's list. `Strip::insert_after_selected` drops a closed entry with the same id, so the closed list does not still offer a tab that is open.
- `[decided-by-agent]` **`close` of the selected tab selects the right neighbour, else the left.**
- `[decided-by-agent]` **Under Warning the threshold is `min(pressure_warning_ms, sleep_after_ms)`**: a memory warning must never make a tab wait longer than it would without one. Same as the brief with the default settings.
- `[decided-by-agent]` **`keep_awake_hosts` match ignores ASCII case** (`SiteUrl::host_str` is lower case, a typed setting may not be).
- `[decided-by-agent]` **`insert_after_selected` refuses a tab id that is already open** (returns false), and keeps pins first.
- `[decided-by-agent]` **`Tab::new(id, last_used)`** builds a blank user `Record` tab; the fields are public for the rest. Where `Persistence` lives is not in the brief: it is in `emblem-domain` (crate root), because `Tab::persistence` returns it and `emblem-store` (L3) can use it from there.

## Still open

- Wire format of `Event` is serde's default (externally tagged enum). Nothing reads it yet; Task 10 stores `Record`s, not raw events.
- `Tab` serialises its `SiteUrl` with credentials (primitives entry). The session (Task 7) should scrub them before writing.
- Nothing updates `last_used` of a tab that is opened in the background and never selected: it counts from `Tab::new`'s `last_used`. The command (Task 13) must pass `now`.
- Sleeping a tab on `Strip::close`/session end ("every tab when the last window closes sleeps at once") and the exemptions that need the engine (on screen in another window, download, floating, call) are not modelled; only the three in the brief are.
- `History` joins `BrowserState` in Task 8; `Event::Visited` starts to change state then.
