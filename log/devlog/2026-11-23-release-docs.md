# 2026-11-23: release 0.1.0 docs, licence, hygiene scan, GitHub issues

Branch `rel-docs` (worktree `emblem-wt-docs`), cut from `p4`, with `main`'s one docs-only commit `254bb5b` (the Windows handoff and every plan, which `p4` did not have) merged in so the docs can link `docs/plans/`. Nothing pushed.

## What landed

- `LICENSE`: MIT, `Copyright (c) 2026 KJ-AIML and Emblem contributors` [decided-by-agent: the owner said open source; MIT matches Search's licence; the holder line is one line to change].
- `README.md` rewritten (what Emblem is, the 0.1.0 scope honestly, the measured numbers, build from source, test worlds, licence, links); `CONTRIBUTING.md`, `ROADMAP.md`, `SECURITY.md`, `docs/CODEMAP.md` (recipes and the port seam table, checked against the code).
- `THIRD_PARTY_NOTICES.md` first paragraph: MIT (Office Commun's MIT notice for Search untouched).
- `docs/emblem/windows-handoff.md` section 3.3: the GitHub repo is now the remote.
- **Gate files, in their own commit for the owner's review**: `Cargo.toml` workspace `license = "MIT"`; `scripts/notices.sh` now leaves out our own crates by name (`emblem`, `emblem-*`, `xtask`) instead of by the `LicenseRef-Proprietary` licence; the comment in `deny.toml`. Without the `notices.sh` change the licence switch breaks the notices gate: our crates would enter the table as MIT and the licence-text step would stop at "emblem-... is not in cargo metadata" (metadata is filtered to crates with a source). Drop that commit to go back.

## Checks run

- `cargo deny --offline check licenses`: **licenses ok** (after the switch; `[licenses.private] ignore = true` covers our `publish = false` crates whatever their licence).
- `scripts/notices.sh --check`: **ok** (no diff) after the switch and the script change.
- `cargo xtask verify --only notices`: there is no `notices` gate in xtask (the notices check is `scripts/notices.sh`); xtask was not built (no long builds in this task).

## Hygiene scan (read-only; history not rewritten)

**Paths replaced in tracked docs:**
- `log/devlog/2026-11-23-p4-a.md`: the owner's home path to the login keychain → `~/Library/Keychains/login.keychain-db`.
- `docs/emblem/windows-handoff.md`: `git -C <the Mac checkout of emblem> bundle ...` instead of the owner's checkout path; the plan's twin outside the repo no longer named by path.
- `docs/plans/2026-11-06-emblem-p0-p2-plan.md`: the path to the private `talvyn-mesh` checkout → its name only.
- The close-outs of P3c, P5a, P6, P3e, P4: the plan paths outside the repo (`sogd-ws/docs/emblem/...`) → `docs/plans/...`.
- Left as they are: `sogd-ws` named as a workspace (not a home path) in `docs/decisions/ADR-001` and `ADR-005` (gate files), the `docs/plans` copy of the design, `log/devlog/2026-11-06-bootstrap.md` and the P7 plan's first line. `/Users/me`, `/Users/someone` and similar in tests are fixtures.
- **No personal e-mail address** in tracked files; every commit's author and committer is the GitHub no-reply address.

**Secret shapes in all history** (`git log --all -S`): `-----BEGIN`, `gho_`, `ghp_`, `github_pat_`, `AKIA`, `password=`, `.p12`, `xoxb-`, `sk-ant`, `sk_live`: **no hits**. `sk-` with 16+ characters: one hit, `254bb5b`, the word "skeleton" in plan text (`task-p4-0-skeleton-brief.md`): not a key. `emblem-update.key` (`4f096a0`, `21bac2d`): only the runbook's instructions and the test that refuses a secret key file. `untrusted comment` / `RWQ...` (`4f096a0`, `21bac2d`, `024c426`): minisign's published example **public** key `RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3` (key id `E7620F1842B4E81F`), used as a test vector. No `.key`, `.p12`, `.pem`, keychain or database file was ever committed. The test strings `t4-user`, `Throwaway-Pass-1` and `emblem-test` are expected.

**Large or binary tracked files:** `THIRD_PARTY_NOTICES.md` (974 KB, generated), `crates/emblem-web-wk/tests/wk.rs` (474 KB), `crates/emblem-engine/tests/cmds.rs` (356 KB); binaries: `assets/Emblem.icns` (130 KB), `apps/emblem/assets/newtab-mark.png`, `apps/emblem/evidence/{window-three-tabs,overlay-suggestions,restored-tab-row}.png`, `spikes/p0-host/evidence/p0-window.png`. The screenshots show only public sites (example.com, rust-lang.org, info.cern.ch, Wikipedia, Hacker News front page): no user data. `spikes/p0-host/evidence/footprint-*.txt` are measurement logs. No history blob over 1 MB.

**Name and icon:** the app is named Emblem (`xtask/src/bundle.rs` CFBundleName/DisplayName), the icon is Emblem's own mark (an orange diamond in an off-white ring on a dark rounded square, drawn by `xtask/src/icon.rs`). `apps/emblem/assets/icons/search.svg` is a generic magnifier glyph. "Search" appears only as the other browser (import label, bench comparison, credits) and as the search-engine settings section. THIRD_PARTY_NOTICES keeps Search's credit.

## GitHub

Labels (`phase:*`, `platform:*`, `area:*`, `owner-only`, `blocked`, `tracking`; `good first issue` existed), milestones `v0.1.0`, `v0.2.0`, `v0.3.0`, `windows`, `linux`, and issues #1 to #31 on `KJ-AIML/emblem` (private). #1 is the pinned "Where we are" tracking issue. ROADMAP.md links them.

## [decided-by-agent]

- MIT and the holder line (above).
- `notices.sh` filters our crates by name (the simplest rule that keeps the table unchanged).
- A `v0.3.0` milestone for extensions, beside the four asked for.
- `docs/plans/2026-11-06-emblem-design.md` (the plans copy, not the ADR) notes the licence change; ADR-001 is a gate file and still says proprietary.

## Still open (owner)

- Review the gate commit (`Cargo.toml`, `scripts/notices.sh`, `deny.toml`) and confirm the licence holder line.
- ADR-001 "License [call]" still says proprietary: amend it or accept a new ADR.
- The `xtask/src/main.rs` usage text lists only `bench demo-local | demo`, not `footprint` or `daily` (gate file).
- Merge `rel-docs` (after `p4`) into `main`.
