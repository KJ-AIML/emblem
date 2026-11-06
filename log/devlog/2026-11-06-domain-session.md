# 2026-11-06: emblem-domain, the session document

What comes back after a restart. Task 7 of the P0 to P2 plan, in `emblem-domain` (L2, pure: no IO, no wall clock, no threads). `crates/emblem-domain/src/session.rs`.

## What landed

- **`SessionDoc { version: u32 (=1), tabs: Vec<SessionTab { url: Option<SiteUrl>, title, pinned }>, selected: Option<usize> }`**, re-exported at the crate root with `SessionTab` and `SessionError`.
- **`SessionDoc::capture(&Strip)`** keeps every tab whose `persistence()` is `Always` (R4: private and bench tabs are left out), in strip order, with its URL, title and pin. `selected` is the selected tab's place among the kept tabs, `None` if the selected tab is not kept. The closed-tab list is not captured.
- **`SessionDoc::restore(self, &mut IdGen, now) -> Strip`**: new ids from `IdGen`; every tab is `Life::Record`, no surface, no holds, `TabOrigin::User`, `last_used = now`; pinned tabs first (each group in document order). `strip.selected` is the tab `selected` points at, `None` when it is out of range or `None`. The selected tab stays a `Record`: `lifecycle::on_select` says `Wake` for it and the engine (Task 13) applies that. The doc comment says so.
- **`SessionDoc::from_json(&[u8]) -> Result<SessionDoc, SessionError::{Unreadable, NewerVersion(u32)}>`**:
  - Not JSON, not an object (array, `null`, number, string), `version` missing, `0` or not a whole number, or `tabs` missing or not a list: `Unreadable`.
  - `version > 1`: `NewerVersion(v)`, checked before anything else is read (a newer layout may differ). A version too big for a `u32` reads as `u32::MAX`.
  - Each `tabs` entry is read on its own, so one bad entry costs that tab only. Dropped: an entry that is not an object, or whose `url` is not a string that `SiteUrl::parse` accepts (`javascript:`, `data:`, garbage, a number, an array). Kept: a missing or `null` `url` (a blank tab); a missing or mistyped `title` or `pinned` takes `""` or `false`; unknown fields are ignored.
  - `selected` follows its tab when earlier entries are dropped (it is recomputed against the kept tabs) and is `None` when it is missing, negative, not a whole number, out of range, or points at a dropped entry.
- **Dependencies**: `serde_json` moves from dev to normal and `thiserror` is added to `emblem-domain` (both already in the tree; `Cargo.lock` gains one line, `THIRD_PARTY_NOTICES.md` is unchanged). `cargo xtask verify` layers and purity pass.

## Numbers

- 25 new tests in `session` (87 in `emblem-domain`, was 62). The brief's five are there under their names (`capture_skips_private_and_bench`, `round_trip_keeps_order_pins_selection`, `restore_makes_records`, `session_rejects_newer_version`, `garbage_is_unreadable`), plus the two the controller asked for (`capture_strips_credentials`, `bad_tab_url_drops_only_that_tab`) and 18 more: version rules, non-object records, nesting 200 000 deep, `tabs` not a list, partial and non-object tab entries, every unusable `selected`, selection through dropped entries and through the pins-first reorder, credentials in a file and in a hand-built document, the wire form, unknown fields, empty strip.
- RED first with `todo!()` bodies: 23 of 25 failed (the 2 that passed are the serialise-only checks), then GREEN, 25 of 25.
- Nine mutations tried, each caught: capture, read and serialise each keeping credentials; no selection remap after a drop; a bad URL becoming a blank tab; no pins-first; `>=` for the version check; `version: 0` accepted; capture keeping private tabs.
- `scripts/ci-local.sh`: exit 0.

## Decided by agent

- `[decided-by-agent]` **No credentials on disk, enforced three times.** `capture` and `from_json` both scrub the URL (`display_without_credentials`, then re-parse), and `SessionTab` serialises its URL through `display_without_credentials`, so a hand-built `SessionDoc` cannot write `user:pass@` either. If the re-parse ever failed (it cannot: only the credentials are removed) the tab becomes blank, never a leak. Query strings and fragments are not touched.
- `[decided-by-agent]` **`SessionDoc` is `Serialize` only.** There is no `Deserialize`, so `from_json` is the only way in and its version check cannot be skipped. Task 10 writes with `serde_json::to_vec(&doc)`; there is no `to_json`.
- `[decided-by-agent]` **The tolerant read is manual, over `serde_json::Value`, not a `Stored` mirror with `deserialize_with`.** It gives the same result as `Settings` (a bad part costs only itself) but the version check has to come before the shape is read, and a derived struct would read a JSON array as a list of fields (`["https://x", "t", true]` would become a tab), which `Settings` avoids with `deserialize_map`. Matching `Value::Object` does the same in one line.
- `[decided-by-agent]` **Structure is strict, entries are tolerant.** A missing or mistyped `tabs` is `Unreadable` (the store quarantines the file and keeps the evidence) rather than "an empty session" that the next save would overwrite. Per entry, only a bad URL (or a non-object) drops a tab; a bad `title` or `pinned` takes its default, as a bad `Settings` field does.
- `[decided-by-agent]` **A blank tab (`url: null` or missing) is a valid entry**, since `Tab::url` is `None` for a tab that has loaded nothing.
- `[decided-by-agent]` **When the selected tab is private or bench, nothing is selected** in the document. The app starts with the persisted tabs and no selection (a bad index restores the same way), so it has one case to handle.
- `[decided-by-agent]` **`restore` builds the `Strip` directly** (pins first, new unique ids, `selected` a tab that is there) instead of calling `insert_after_selected` per tab, which scans the strip each time: a hostile file with many tabs would take quadratic time.
- `[decided-by-agent]` **`pinned` order persists as the strip has it**; `restore` also puts pins first when a document lists them out of order, since that is a strip rule.
- `[decided-by-agent]` **`SessionError` carries no reason text** (the brief's two unit-like variants). Display messages only.

## Still open

- `from_json` has no cap on the number of tabs: a very large file restores that many `Record` tabs (no web views, so R1 holds) and costs memory in proportion to the file. A cap is a store decision (it can bound the file size).
- The windows of a session: one strip only. Multi-window sessions need a `version: 2` document (and then `NewerVersion` is the guard for a downgrade).
- `last_used` is not saved, so every restored tab counts from the restart. Restored tabs are `Record` (no view), and `tick` only sleeps `Background` tabs, so they stay `Record` until selected; the selected one is woken by the engine (Task 13).
- Fragments and query strings (tokens in URLs) are written as they are; only `user:pass@` is removed.
