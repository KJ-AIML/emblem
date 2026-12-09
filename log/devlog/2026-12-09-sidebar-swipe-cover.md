# 2026-12-09: the swipe that changes Space is heard while the Spaces move (`fix/sidebar-swipe-cover`)

## What landed
- `apps/emblem/src/ui/sidebar.rs` `changing()`: the cover over the other Space's layer is `.block_mouse_except_scroll()` instead of `.occlude()`. Presses on that layer's tabs still stop there, and scrolls now reach the sidebar's `.on_scroll`, which is the swipe moving the layers. Found in the Windows 11 QA of the 0.1.2 RC (comment on #73).
  - **Why:** in GPUI (rev `1478fb5`, `window.rs` `hit_test`), a `BlockMouse` hitbox ends the hit test. So while the other layer was under the pointer, the sidebar's hitbox was not in `mouse_hit_test.ids`, `should_handle_scroll` was false, and the swipe heard nothing. `BlockMouseExceptScroll` keeps hitboxes behind it in `ids`, which feeds scroll, but cuts `hover_hitbox_count` at the cover, which blocks hover and presses.
  - **What it fixes:**
    - With **Fade**, the cover sits over the whole list for 400 ms. The rest of the same swipe then arrived more than `SWIPE_GAP` later, counted as a new swipe, and changed Space again: 2–3 changes for one long swipe. A second flick during the fade was dropped.
    - With **Follow**, the drag went quiet as soon as the incoming layer reached the pointer, and `Drag::poll` let go there. With the pointer near the sidebar's left edge, the list only ever moved ~20 pt and sprang back.
  - **What it does not touch:** the other layer has no scroll listener and no scroll container (`other_layer`: `overflow_hidden` and plain rows), so the swipe is the only new listener that hears these scrolls.
- Test `ui::sidebar::tests::the_other_layers_cover_blocks_presses_but_not_the_swipe` reads `changing()`. It must not use `.occlude()`, and it must use `.block_mouse_except_scroll()`. This is a source scan, like `every_gpui_hook_of_the_foot_and_its_cards_is_guarded`, because the app has no GPUI test harness. The behaviour is pinned by the live matrix below.

## Numbers
- `scripts/ci-local.ps1`: `ok` (fmt `--check`, clippy `-D warnings`, `cargo xtask verify` with `parity ok (257 OS branches in 32 files, 40 registry entries)`, deny, notices). **2,849 passed, 0 failed, 25 ignored across 53 suites.**
Windows 11 (`10.0.26300`), release builds, test world with 3 Spaces (Personal, Work, Play), sidebar 200 pt. The swipes were sideways-wheel events injected with `mouse_event(MOUSEEVENTF_HWHEEL)`. On Windows that is the same path as a precision touchpad's two-finger pan (`WM_MOUSEHWHEEL` → `ScrollDelta::Lines`, `TouchPhase::Moved`).

The harness:
- reads the settled Space from the sidebar header, against references captured per Space;
- records every Space it passes through;
- pins the window before every run and forces the US layout;
- counts any focus, position or layout change. It counted 0 in the runs below.

The **swipe matrix** is 4 motions × 5 swipes × 3 pointer positions × 2 directions; "pass" means exactly one change, the right way.
- **Swipes:**
  - 120 × 3 pt over 1.9 s;
  - 60 × 6 pt over 1 s;
  - 30 × 11 pt over 0.5 s;
  - 60 × 45 pt over 1 s;
  - 2 wheel-tilt notches.
- **Pointer positions:** 20, 100 and 180 pt into the sidebar.

| motion | `main` `fcb557c` (0.1.2) | this branch |
|---|---|---|
| None | 30/30 | 30/30 |
| Slide | 22/30 | 30/30 |
| Fade | 12/30 | 30/30 |
| Follow | 9/30 | 30/30 |

How `main` fails:
- **Slide:** 2–3 changes when the layer passes under the pointer.
- **Fade:** 2–3 changes for every swipe over ~0.5 s.
- **Follow:** with the pointer near the sidebar's left edge it never changes. Elsewhere, 2–3 changes.

**Regressions checked on this branch, all as on `main`:**
- A press on the outgoing Space's rows during an Alt+2 change (Slide and Fade; 2 rows × 3 moments) does nothing.
- A vertical wheel during a change does not change Space.
- Mouse Back and Forward work.
- Rapid Alt+2, Alt+3, Alt+1, Alt+3 ends on the last Space.
- Ctrl+Alt+Left and Right work.

**Two flicks 250 ms apart** change Space twice. On `main` with Fade the second flick was lost.

**Follow, a short drag (30 pt, springs back)** with a press on the incoming layer:

| press | result |
|---|---|
| none | 5/5 stay |
| on the incoming Work tab row | 5/5 stay (the press does not reach the tab) |
| on an empty spot | 5/5 stay |

## [decided-by-agent]
- I fixed the cover rather than making `Swipe`/`Drag` bridge a gap during an animation. The cover was the cause, and a longer gap would also merge two real, separate swipes.

## Still open
- **The Thai layout and number or punctuation shortcuts on Windows:** with Thai selected, Alt+1…9 and Ctrl+, do nothing (letters and arrows work). GPUI names a key by the current layout's character (`gpui_windows` `get_key_from_vkey`), so the 1 key is `ๅ`. This is separate from this fix and predates 0.1.2. It is filed as its own issue.
- **No real touchpad and no Mac yet:** the runs above used injected wheel events; a real two-finger swipe with Fade and Follow is still to do, on both.
- The Mac has the same code, so it should have the same bug and the same fix. This needs a Mac trackpad check: Fade, one long swipe on the sidebar should change Space once; Follow, starting with the pointer near the sidebar's left edge, should follow.
