# 2026-12-08: Windows `reduce_motion()` follows "Animation effects" (`win/reduce-motion`)

## What landed
- `crates/emblem-sys-win/src/os.rs`: `reduce_motion()` reads `SPI_GETCLIENTAREAANIMATION` (Settings > Accessibility > Visual effects > "Animation effects"; the classic "Animate controls and elements inside windows") on every call, so a change applies without a restart. It was always `false`. Read failure keeps animations on (Windows' default). Callers are unchanged: the Welcome animation (`welcome.rs`) already reads it, and the Space-switch animation PR reads the same function.
- Parity `G-12`: the Reduce Motion half is now followed on Windows.

## Numbers
- `emblem-sys-win` `os::tests`: 3 passed; 1 ignored manual test (`follows_the_animation_effects_setting`).
- `scripts/ci-local.ps1`: `ok` (**2,789 passed, 0 failed, 23 ignored across 53 suites**; `parity ok: 260 OS branches in 33 files, 40 registry entries`).
- Live toggle on Windows 11 (`10.0.26300`): session-only `SPI_SETCLIENTAREAANIMATION` on → `reduce_motion() == false`, off → `true`, on → `false`; the setting was restored to its original value.

## [decided-by-agent]
- `SPI_GETCLIENTAREAANIMATION` rather than `UISettings.AnimationsEnabled` (WinRT): the same switch, a plain Win32 call, no new `windows` features.
- An unreadable setting means "do not reduce", matching the Mac's behaviour when the flag is absent.

## Still open
- The Welcome page reads the value when it is built and each time a Welcome tab is shown anew; it does not listen for `WM_SETTINGCHANGE`, so a change while Welcome is on screen applies the next time it is shown (same as the Mac).
