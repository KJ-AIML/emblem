# 2026-12-03: the Mac/Windows baseline (rules, registry, templates, `parity` gate)

The owner saw that the Mac and Windows windows differ (the sidebar's top row) and asked that the two be held to one baseline: every issue and PR compares both platforms, differences are allowed where the OS forces them, and the whole stays one product.

## What landed
- `docs/emblem/parity-mac-windows.md`: the rules (six), how a change is checked in both directions, and a registry of every difference found by reading both sides: 19 `D` (by design), 13 `G` (a gap), 7 `B` (a bug or a stale text), plus the per-feature table. Three read-only auditors went through the page engines, the OS layer and the UI/keys/menus/settings/tests; every claim used in the registry that sounded surprising was re-read in the code by hand (Ctrl+Tab switcher is a stub, About returns false, `InstallRules` is a no-op, `background` is always false, `share_store_with` is ignored, the Mac glyph texts, Ctrl+F5 to an unsupported effect).
- `xtask/src/parity.rs` and the `parity` gate in `cargo xtask verify` (after `never-abort`): counts, per file of the shared code (`apps/`, `crates/`, not the four platform crates), the `cfg(..)` and `cfg!(..)` whose condition names `windows`, `unix` or `target_os` (through the lexer, so comments and strings do not count), and compares with `docs/emblem/parity-sites.txt` (path, count, registry ids). Findings: no row, a count that changed, a row for a file with none, no id, an id the registry does not have, a file listed twice. Today: 263 OS branches in 31 files, 39 registry entries.
- `.github/pull_request_template.md`, `.github/ISSUE_TEMPLATE/{bug,task,config}.yml`: the "Platforms" part asks where the change lives and, for the other platform, one of: same by construction (the test that runs in both jobs), checked (what, where), not needed (why), not checked yet (issue and entry).
- `AGENTS.md`, `CONTRIBUTING.md`, `CONTRIBUTING-WINDOWS.md`, `README.md`: the rule and the new gate name; an "Incoming changes" entry in `docs/emblem/windows-status.md` for the Windows agent.
- Issue #65 tracks the open `B` and `G` rows.

## Numbers
- xtask tests 174 passed (13 new in `parity`). fmt, clippy `-D warnings` and `cargo xtask verify` run on the branch.
- Mutations run on the real tree, each caught: a count changed (2 to 3), a row removed, an id the registry does not have. The gate was also run first with an empty table: it listed all 31 files with their counts, which is how the table was made.

## [decided-by-agent]
- The gate counts per file, not per line: a refactor that moves a branch inside a file changes nothing, and a branch added or removed changes the count, which is the moment somebody must say what the other OS does. Per line would break on every edit.
- The platform crates are not scanned: they are the OS-specific side by definition; the registry covers them by hand (D-09 to D-19).
- A row needs at least one registry id, and every id must exist. The registry's first cell is the id (`D-`, `G-`, `B-` and two or three digits), nothing else is parsed.
- Blank issues are off (`config.yml`): the two forms are the way in. An agent that files with `gh issue create --body` follows the same headings by hand.
- The PR that adds this changes gate files (`xtask/**`, `.github/**`): the owner reviews it (AGENTS.md; CODEOWNERS).

## Still open
- The gate cannot see a runtime OS name (`Keymap::for_pc` is chosen at run time) or a `cfg_attr`; those stay a matter of the registry and review.
- Nothing yet compares the two layout plans (B-05) or ties the Windows menu hints to the keymap (B-04).
- CI on GitHub fails on both OSes on the wall-clock test `rank_perf` (#64), so a red `ci-ok` is not yet a signal; the gates run locally (`scripts/ci-local.sh`) are.
- Branch protection (a required check on `parity`) waits for the repository to be public.

## First item of #65 closed: B-03, the Bookmarks page's Import… and Export… (Windows)
- The audit said controls shown on Windows do nothing. Each was read before it was fixed: the Bookmarks page showed Import… and Export… on Windows, where the OS file panels answer "cancelled" at once (`emblem_sys_win::panels`), so they did nothing. They are now shown only where `platform::CAN_PICK_FILE` is true (the Mac). The registry's B-03 was narrowed to what was read (Share and Hide-part-of-a-page were not controls Windows shows).
- Mac: the page was opened in a test world with the built binary: New folder, Import… and Export… are all there, as before. Windows: not run (no Windows machine); the change uses a constant that exists on both and adds no `cfg`.
- `[decided-by-agent]` Hide the two buttons rather than say "not on Windows yet": the Welcome page already hides the same step with the same constant.
