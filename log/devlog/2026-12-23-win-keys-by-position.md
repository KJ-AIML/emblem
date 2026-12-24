# 2026-12-23: Windows shortcuts stay on their keys in every keyboard layout (#76)

Branch `win/76-keys-by-position`, from `main` 90cee2f (0.1.5). Windows agent.

## Cause
GPUI on Windows names a key by the character it types in the current layout (`MapVirtualKeyW`). With
Thai Kedmanee the `1` key is `ๅ` and `,` is `ม`, so `alt-1` and `ctrl-,` never matched. Letter keys
keep their Latin name in every layout, so Ctrl+T worked. A focused page was never affected in the
same way: `win_accel` matches virtual keys.

It was worse than #76 says. In Thai the `3` key types `-` and Shift+`]` types `,`, so on 0.1.5
**Ctrl+3 zooms out** and **Ctrl+Shift+] opens Settings** (both seen by hand on the release build).
Every shortcut on a digit or punctuation key was dead or on the wrong key, not only Alt+1…9 and Ctrl+,.

## What landed
- `win_accel::in_layout` (pure): the accelerator as GPUI must be given it in the current layout
  (`alt-1` is bound as `alt-ๅ`; with Shift, the shifted character and no `shift`).
- `emblem_sys_win::keyboard`: `key_name(vk, shift)` and `layout()`.
- `platform::keys`: the Windows body, and an unchanged pass-through on the Mac.
- `app.rs`: keys are bound under those names, and the layout is compared before each key is matched;
  when it has changed the keys are bound again, first.

## [decided-by-agent]
- **Not GPUI's own "key equivalents" path** (the fix idea in #76). I built it first and it failed by
  hand after a second layout switch: GPUI refreshes its mapper only on `WM_INPUTLANGCHANGE`, and
  Windows does not send that to Emblem's window while a page (another process) has the keyboard.
  Comparing the layout before each key cannot miss a switch; it costs one `GetKeyboardLayout` a key.
- **By key for every layout, not only Thai.** On AZERTY, Ctrl+1 is now the `1` key without Shift.

## Tests
- `win_accel`: the full Kedmanee table by name; the whole PC keymap in US and Thai, no two shortcuts
  on one key (this is the test that catches Ctrl+3 as zoom out).
- `emblem-sys-win` `tests/keyboard_layout.rs`: under the real US and Thai layouts, our names are the
  ones GPUI's own mapper has, on the same keys.
- `app.rs`: the keys go through `platform::keys::bound`, and the layout check is before the match.

## By hand (Windows 11, Thai layout read back as active, test worlds)
Input was posted to Emblem's windows as key messages, not typed on the physical keyboard.
- Ctrl+2, 3, 9, `-`, `=`, 0, Shift+`[`, Shift+`]`: 27 of 27 over Thai → US → Thai. 0.1.5 on the same
  script: 19 of 36 wrong (some follow from an earlier wrong key).
- Ctrl+, opens Settings; Alt+1 / Alt+2 change Space.
- Typing still gives Thai: a Space named `ๅกม-บ` with keys 1, D, `,`, 3, `[`.

## Gates
fmt, clippy and deny are clean; `cargo xtask verify` OK: 3,130 tests passed, 0 failed, 26 ignored.

## Still open
- Mac with the Thai layout (⌘1–9, ⌘,): not checked here.
- A physical-keyboard pass by the owner.
