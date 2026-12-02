## What and why

<!-- One or two sentences, and the issue: Closes #N -->

## Platforms

The rules are the first section of `docs/emblem/parity-mac-windows.md`. "Not looked at" is not an answer.

**Where does this change live?** (tick one)

- [ ] Shared code (`apps/`, `emblem-engine`, `emblem-domain`, `emblem-store`, `emblem-blueprint`, `emblem-net`): both platforms get it
- [ ] Mac only (`emblem-sys-mac`, `emblem-web-wk`, `xtask`)
- [ ] Windows only (`emblem-sys-win`, `emblem-web-wv2`, `packaging/windows`)

| | macOS | Windows |
|---|---|---|
| What the person sees or gets | | |
| How it was checked (the command, the test name, or driven by hand: say which) | | |

**The other platform** (tick one and fill the line)

- [ ] Same by construction: shared code, and this test runs in both CI jobs: `…`
- [ ] Checked there: what was run, and where: …
- [ ] Not needed, because: …
- [ ] Not checked yet: issue #… is open for the other side, and the registry has a `G-` or `B-` entry for it

## Registry and OS branches

- [ ] This adds or removes a `cfg(windows)`, `cfg!(windows)`, `cfg(unix)` or `cfg(target_os = ..)` in shared code: `docs/emblem/parity-sites.txt` and the registry entry it names are updated (`cargo xtask verify --only parity` is green)
- [ ] No new difference between the platforms, **or** it has an entry (`D-`, `G-` or `B-`) in `docs/emblem/parity-mac-windows.md`
- [ ] Shared code is touched: it is listed in `docs/emblem/windows-status.md` ("Needs Mac verify" from Windows, "Incoming changes" from the Mac)

## Gates

- [ ] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask verify`
- [ ] A devlog entry in `log/devlog/`
