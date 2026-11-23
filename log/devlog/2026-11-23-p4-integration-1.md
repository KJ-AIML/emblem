# 2026-11-23: P4 Task I, integrator step 1 (the seams between A, B and C)

Branch `p4`, base b013a61 (Task 0, B, C and A merged). Plan `docs/emblem/2026-11-23-emblem-p4-passwords-plan.md`
(Task I step 1); ledger rulings 1 to 4. Not touched: `crates/emblem-web-wk/src/forms.*` and the
engine's tracker/offers logic (builder F-page owns them).

## Seam by seam

1. **A's seams with B (import, clipboard clear, Passwords page groups).** A had already written
   against B's real signatures (`import::parse_csv`/`plan`, `clip::should_clear`,
   `manage::by_site`/`filter`). Once B was merged, the only thing left was the `#[ignore]` on the
   three seam tests. Removed. All three pass with B's real functions:
   `copy_then_90_s_on_the_fake_clock_clears`,
   `importing_the_same_fixture_file_twice_adds_nothing_the_second_time`,
   `rows_group_by_site_and_search_by_site_or_username`.
2. **Effect and reply pairs.** New `apps/emblem/src/vault/seam_tests.rs`, 10 tests. They use the
   real engine and registry, `AppWeb<FakeWeb>`, the app's `Keeper` over `FakeVault`/`FakeAuth`/
   `FakeBoard`, and a driver that does what `Browser::settle` and `effects::drive` do. Every
   `Step::Tell` is executed as the internal command with the keeper's own params, and the test
   asserts that the engine took it. The params use `deny_unknown_fields`, so a payload drift fails
   the test.
   - `vault.load`/a waiting field → `VaultLoadIndex` → `vault.indexLoaded {entries}`: connected.
   - `VaultCompare` → quiet read → `vault.compared {hold, same}`: connected. Same password: no
     prompt and the hold is dropped. Another password: Update prompt, saved over the same id.
   - Import → `vault.imported {report}`, then a reload: connected.
   - Reload after save, edit, delete, import and touch (decision 15): connected. Every
     `Done::Wrote` lists again. The ids stay stable across reloads (M2).
   - `VaultFill` → C's `vault_fill` → `done(true)` → touch: connected. **Changed:** the driver
     called `WkEngine::vault_fill` directly, so no test could see that call. The keeper's page-side
     trait `Holds` gains `fill` (the `WkEngine` impl calls `vault_fill`), and `drive` now goes
     through it. The testkit's `FakeWeb` gained the page side: `holds`, `dropped_holds`, `fills`
     (`VaultFillSeen`), `fill_writes`, `vault_fill` / `vault_with_hold` / `vault_drop_hold`
     (mirrors of `WkEngine`'s), and `forms_on()`. It is the same `impl Holds` path as production.
   - `VaultCheckSignIn`: `AppWeb` sends it to the page (C's `wiring.rs` change), and the test
     asserts it reaches `FakeWeb.applied`. A's `Keeper::start` has a no-op arm for it. That arm is
     unreachable from `AppWeb` and harmless, so it was kept. Nothing else in A's code handles it.
   - The end-to-end test runs this flow: flag on via `settings.set` (`SetFormsEnabled {on:true}`
     reaches the fake), a `SignInField` on a saved site, the index loads, the offer rows show,
     `vault.fill` with a gesture, the fake saw `vault_fill` with the right tab, site, username and
     password, and FakeVault `touch` ran. Then a new sign-in sent, committed, LoadFinished, the
     check, the prompt, `vault.answerPrompt save`, and FakeVault `save` ran with the held password.
     The hold was dropped and the index reloaded. Reveal and copy ask `FakeAuth` first, and a deny
     reads nothing.
   - With the flag OFF: a real `wiring::launch` from a temp folder, `session.restore`, a tab,
     Committed/LoadFinished/Title, and a rogue page's SignInField/Sent/Checked. Then the Passwords
     page, `vault.load` and every vault command with a gesture. Zero calls on FakeVault, FakeAuth
     and FakeBoard, no fill, no tell, no notice, and no `SetFormsEnabled {on:true}` or
     `VaultCheckSignIn`.
3. **A profile switch and the flag: was disconnected.** A switch goes through `install_state`, not
   `settings.set`, so nothing sent `SetFormsEnabled`. Settings are per world today
   (`enter_profile` keeps them), so the flag cannot actually differ across a switch, but nothing
   guarded it. **Changed** `wiring::switch_profile`:
   - Inside the `install_state` closure, `Event::VaultOff` is applied when the entered state's flag
     is off. That drops the index, offer, prompt, tracker (holds) and pending field.
   - `SetFormsEnabled {on: flag}` is then sent to the web engine before `session.restore` makes
     the new view. It is sent on every switch: C's install is idempotent. Off, web-wk drops every
     hold.
   - `SwitchReport.forms_on` is new. `Browser::run_profile_ops` calls `Keeper::forget_page` (pads
     and reveal) when it is false.
   - The launch was already right: `main.rs` calls `wk.set_forms_enabled(flag)` before any view.
   - Test: `a_profile_switch_tells_the_web_engine_the_flag_and_off_drops_the_vault_state`. Flag
     on: `[true]` is sent and the index is kept (one vault per world). Flag off with an index in the
     state: `[false]` is sent, the index, offer and prompt are gone, and `forms_on == false`.
     Mutation: removing the send, the `VaultOff` or C's routing fails 3 of the seam tests (checked,
     then reverted).
4. **`Effect::VaultTrashFile`.** No command emits it. The page's Move to Trash calls
   `effects::trash_imported_file` at the click. This is kept (ruling): it is UI-only app code,
   the engine has nothing to decide, and the only datum is the path of the file the person picked
   in the open panel (`Import.path`), never a secret. The doc comment on `trash_imported_file` now
   says so. The keeper's `VaultTrashFile` arm stays for a later command. The import test checks
   that the path stays app-side after `vault.imported`.
5. **The probe and the overlay.** `window.probe`'s `vault.offerRect` is `OfferShown.rect` as
   given. It is in points of the page view (web-wk already multiplied it by the zoom), **not**
   window coordinates. The overlay is `offer_list::place(slot, rect, rows.height())`: x =
   slot.x + rect.x and y = slot.y + rect.y + rect.h + `GAP` (6 pt). The width is the field's,
   clamped to 240..360. Test: `the_probes_offer_rect_is_the_field_the_overlay_hangs_under` (and no
   username in the probe).
6. **`grep -rn "P4 skeleton" apps crates`** finds nothing. A removed both of its allows.
7. **The menu and the page.** ⌥⌘L is bound to `page.open {"page":"passwords"}`, and the App menu
   item is `bound(…, "cmd-alt-l")`, which takes the keymap's params (menu.rs `TODAYS_MENUS` pins
   the item). Running it opens `emblem://passwords`. `page.text` and `page.screenshot` answer
   `Unavailable` for that tab, and no keychain or auth call is made. Test:
   `passwords_alt_cmd_l_opens_the_page_and_scripts_cannot_read_it`.

Also: a stale comment in `main.rs` ("Task 0 keeps it in memory for every world") now says what
`for_world` does.

## Numbers

- New tests: 10 (`vault::seam_tests`). Un-ignored: 3.
- `cargo fmt --all` clean. `cargo clippy --workspace --all-targets -- -D warnings` clean. No new
  `#[allow(`.
- Gates, run one at a time: layers ok, never-abort ok, purity ok, unsafe ok, commands-complete ok
  (128 commands).
- `cargo test -p emblem-domain -p emblem-engine -p emblem-testkit -p emblem-store -p emblem-sys-mac
  -p emblem --no-fail-fast`: **2,421 passed, 0 failed, 8 ignored** (`rank_perf` passed in that
  run; run alone afterwards under machine load it failed its timing bound once, untouched).

## [decided-by-agent]

1. `SetFormsEnabled` goes out on every profile switch, not only when the flag changed. The flag
   cannot change on a switch today, so a "changed" check could never be tested, and the send is
   idempotent.
2. `Holds::fill` is the keeper's one way to fill (the trait was holds-only). The name was kept to
   keep the diff small.
3. `FakeWeb::vault_fill` refuses a tab with no live view or with the forms switch off (the last
   `SetFormsEnabled` it saw), as `WkEngine` does. It answers `done` at once.

## Still open

- **For Task I's real-app drive:** the probe gives the field's rect in the page view, not on
  screen. To click a row, the drive needs the page slot's origin in the window, and the window's
  origin on screen. Nothing gives a script the slot origin today. Either the drive measures it
  from a screenshot, or a test-world probe field for the slot frame is added (an engine-side
  change: the engine does not know the slot, so the app would have to report it).
- The keeper's clip wait survives a flag-off and a switch until its own 90 s timer, which then
  clears only if the board is unchanged (A's note, unchanged).
- The `Keeper::start` arm for `VaultCheckSignIn` is dead code from `AppWeb`'s side (kept
  deliberately).
