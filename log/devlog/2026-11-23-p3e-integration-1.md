# 2026-11-23: P3e integration step 1, the seams of streams A and B

Branch `p3e` from bd9be61 (skeleton + A, B, C merged, no conflicts). Plan:
`docs/emblem/2026-11-23-emblem-p3e-page-tools-plan.md` Task E; ledger rulings 6 (b, a) and 9 (b, c).

## What changed, per seam

1. **Stop before the load starts (A seam 1, ruling 9b).** `Delegate::stopped()` in
   `crates/emblem-web-wk/src/delegates.rs` (A's code as written: `Loads::cancelled_unstarted`, then
   `load_over`), called from `page_tools::stop_loading` right after `stopLoading()`. The "Known gap"
   paragraph of `page_tools.rs`'s docs now says how the gap is closed. Live check
   `stopLoading right after loadRequest: exactly one LoadFinished` (`ends == 1`, was `<= 1`).
2. **Save notices (A seam 2, ruling 9c).** `Browser::save_waits: Vec<(ReplyId, SaveKind, String)>`,
   `watch_save` and `reap_saves` (reaped in `settle` after `reap_update`). `page_tools::save` runs
   the command with `Browser::run(.., Call::ui(), ..)`: `Pending` -> `watch_save(reply, kind, file
   name)`; an error now -> logged and the kind's "Couldn't …". The words are one pure function,
   `page_tools::saved_notice(kind, name, &answer)`: "Saved <name>", "Couldn't export page",
   "Couldn't save page" (the reason only logged), with a unit test.
3. **Notices (A seam 3, B's line, ruling 6a).** `notice::for_result`: `tab.copyMarkdownLink` ->
   "Link copied" (after the Clean link line), `tab.stopSound` -> "Paused"; both in
   `copying_says_so_and_a_tab_with_no_page_says_that`.
4. **`NOT_BUILT_YET` (A seam 4).** Deleted from `cmds/page_tools.rs`: nothing used it
   (`tab_menu.rs` no longer does after B).
5. **⌘L in a mode (ruling 6b).** `WindowView::focus_field(asked, ..)` with `Asked::{Address, Keep}`
   and the pure `begins_address(editing, mode, asked)`: the engine's `FocusField` (⌘L, ⌘T, the first
   focus) asks for the address, so Search Tabs or Rename end (their rows cleared) and an address
   edit begins; the field's `Clicked` (a click, and `begin_mode`, which sends it) keeps the edit
   in its mode. B's two hooks (`fn suggest`, the `pill_state` call) and its source test in
   `field.rs` are untouched and green. Test:
   `cmd_l_in_a_mode_opens_the_address_and_a_click_keeps_the_edit` (the state table plus the two
   wiring lines).
6. `grep -rn "P3e skeleton" apps crates`: nothing. `grep -rn "not built yet" apps crates`: only the
   Settings `Status::NotYet` words from P6 (docs in `ui/pages/settings.rs`, `blueprint/fields.rs`,
   and the `flags.easylist` example error "the feature is not built yet" in `cmds/settings.rs`,
   present on `main` 421a9e0): that is a real feature's wording, not a stub, so left alone.

## [decided-by-agent]

1. ⌘L could not be the one-line change B proposed: `begin_mode` reaches the window through
   `FieldEvent::Clicked` -> `focus_field`, so ending the mode there would have ended every mode as
   it began. `focus_field` now takes who asked; only the engine's `FocusField` switches to the
   address.
2. Switching from Search Tabs to the address clears the mode's rows (the address edit starts with
   none, as ⌘L always does).
3. A save refused at once (not `Pending`) says the kind's "Couldn't …" (A's sketch said nothing in
   that case; before, `Browser::ui` said the engine's sentence).
4. The "not built yet" words of the Settings `NotYet` status stay (pre-P3e, a real feature).

## Numbers

- `cargo test -p emblem-engine -p emblem-domain -p emblem-sys-mac -p emblem-web-wk -p emblem`:
  **2,161 passed / 0 failed / 131 ignored**.
- web-wk live suite (`cargo test -p emblem-web-wk --test wk -- --ignored`, UI lock held):
  **124 passed / 662 checks / 0 failed** (same count as A's: one check tightened, none added);
  `stopLoading right after loadRequest` ends 1; `every_load_ends` and `same_document_*` green.
- `cargo fmt --all` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean; gates
  layers, never-abort, purity, unsafe, commands-complete (**112 commands**) ok. No `#[allow(` added,
  no gate file touched.

## Still open

- Integrator step 2 (controller): full workspace test, `ci-local`, reviewers, live drive, bench.
- Not driven live here: the "Saved <name>" / "Paused" / "Link copied" notices on screen and ⌘L
  inside Search Tabs (unit and source tests only).
- From the stream devlogs: inspector docks in the page card (ruling 9a); Rename ends only on Enter
  (6d); the ignored 50 ms lazy-menu timing test; leftover per-world WebKit stores.
