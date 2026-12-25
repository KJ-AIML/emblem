# 2026-12-25: agent sessions name no Mac on Windows (#136)

Branch `fix/win-agent-wording`, from `main` f25c13c. Windows agent. Words only, no behaviour.

## What landed
- What an agent reads is now true on both systems: a site whose proof can't be asked for says "Touch ID,
  Windows Hello or your password, and this computer can't ask"; `emblem-mcp` calls Emblem "a web browser",
  not "a macOS browser", and says "the computer slept or was locked".
- Settings > Agent activity says "Windows Hello allowed" on Windows (`os_copy::proof_words`), and a
  session ended by a lock says "the computer slept or its screen locked" on both.
- The updater's disk error says "this computer" on both.
- A test keeps "Mac" out of these on Windows.

## Mac
Three shared sentences change there too: "the Mac" and "this Mac" become "the computer" and "this
computer". The Mac still says "Touch ID" in Agent activity.

## Still open
- `scripts/*.py` and the ADRs still say "Touch ID" and "Mac"; they are not shown to a person using Emblem.

## Numbers
- `ci-local.ps1`: 3,273 passed, 0 failed, 30 ignored; parity ok (173 OS branches in 33 files, 42 registry entries).
