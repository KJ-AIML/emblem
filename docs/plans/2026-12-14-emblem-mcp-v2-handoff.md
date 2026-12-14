# Handoff: `emblem-mcp` v2 (the native AI browser surface)

**For:** the agent that builds `emblem-mcp` v2. **Reviewer:** the Mac controller (another agent), who reviews every PR you open; it doesn't write this code. **Owner:** merges, and runs the Heli grants for push and merge.

Read in this order:
1. This file.
2. The research it rests on: `docs/emblem/research/2026-12-09-emblem-mcp-v2.md` (sections 0, 1, 5–8). It's long; sections 2–4 are background.
3. `AGENTS.md`, `docs/decisions/ADR-001-emblem-design.md` (rules R1–R9), `docs/decisions/ADR-004-emblem-mcp.md` (v1's decisions), `docs/emblem/parity-mac-windows.md` (every change says what it does on the Mac and on Windows).
4. `apps/emblem-mcp/` (v1: README, `tools.rs`, `untrusted.rs`, `world.rs`) and `apps/emblem/src/script.rs` (the script socket).

## Where it stands (2026-12-14, `main` = `e82f7e1`, 0.1.4)

- **v1 is shipped in the repo, not in the app bundle (ADR-004):** `apps/emblem-mcp`, about 3,800 lines, a JSON-RPC/stdio MCP server with 8 fixed tools (`open_tab`, `navigate`, `read_page`, `wait_for`, `screenshot`, `list_tabs`, `find`, `close_tab`).
  - Each tool is a fixed use of the script socket (`tab.new`, `tab.navigate`, `page.text`, …).
  - It refuses every world but a named **test world**, before it touches a socket, and checks the socket peer's uid.
  - Page text comes back in nonce-delimited `UNTRUSTED PAGE CONTENT` blocks.
- **On Windows the script pipe doesn't exist yet (#17, P7 W1b):** `emblem-bench` and `emblem-mcp` are stubs there. Engine-side work can be built and tested for WebView2, but the MCP server can't reach a Windows Emblem until #17 lands.
- **v2:** researched on 2026-12-09 (the report above); no code. Branch `spike/mcp-v2` has no commits; ignore it.

## Goal

An MCP surface that beats Playwright MCP on real tasks:
- a compact page model with stable refs, computed where the page can't see or forge it;
- actions by ref that return a one-line result and a short diff;
- host-drawn marks on screenshots;
- later, console, network and storage behind capability flags;
- later still, a consent model safe enough for the real profile.

On the Mac, compete on accuracy and safety, not on network depth: public WKWebView API can't see subresource traffic.

## Decisions taken for you `[decided-by-agent]` (the owner doesn't want questions; these are the research's defaults)

1. **Scope of this handoff: Phase 0 and Phase 1 only, in test worlds only.** Phase 2 (console, network, storage) comes after Phase 1 is merged and benchmarked. Phase 3 (the real profile, consent, audit) needs a new ADR and the owner's go. **Nothing in this handoff may reach the real profile:** ADR-004 decision 3 and R9 stand.
2. **Page model:** port Playwright's role/name computation and ARIA-snapshot logic (Apache-2.0) into Emblem's injected script.
   - Keep Playwright's Apache-2.0 header in each ported file and add Playwright to the hand-kept part of `THIRD_PARTY_NOTICES.md` (outside the generated markers: `scripts/notices.sh` only writes the crate sections, so ported JS needs its own entry). `cargo deny` and `scripts/notices.sh --check` must stay green.
   - It runs in the existing isolated world: `WKContentWorld` "Emblem" on the Mac, a CDP isolated world on WebView2.
   - Refs are `e<N>`, scoped to (tab, document). A stale ref answers `stale-ref: take a new snapshot`.
3. **Every new capability is an engine command with `Surfaces::SCRIPT` only** (family `agent.*`), so the script socket, the caps and R4 (no private tabs) apply as they do today. No generic `evaluate`, `cdp` or `run_code` tool in this phase.
4. **Capability flags** go in `emblem_engine::ports::Capabilities`, filled per engine (WebView2 uses a full struct literal, so each flag is decided per platform). The MCP `capabilities` tool reports them.
5. **Mac trusted input:** a 2–3 day spike first (do native events reach a WKWebView that isn't on screen?). Until it answers, `act` on the Mac uses JS events and marks the result `isTrusted:false` in its answer. Don't select the person's tab to make input work: that changes what they see.
6. **Marks on screenshots are drawn in Rust on the PNG**, never in the DOM.
7. **`emblem-mcp` stays out of the app bundle** (ADR-004, R6). No change to bundling.
8. **WebMCP page tools, React/Vue inspectors, sources, performance:** not in this handoff (Phase 4).

## Work: Phase 0 then Phase 1, as small PRs

Each PR is one reviewable slice, about 300–800 lines plus tests. Suggested order:

| PR | Slice | Done means |
|---|---|---|
| 0a | ADR-009 "emblem-mcp v2: page model, refs, capability flags (test worlds)" | Decisions 1–8 above, the threat model in test worlds, what v1 keeps |
| 0b | `Capabilities` flags + `agent.*` command family skeleton (answers "not built yet") + `capabilities` MCP tool + parity registry rows | registry counts updated, `commands-complete` and `parity` gates green |
| 1a | Snapshot script (ported role/name, refs, `interactive\|full`, `max_chars`, truncation marker) + `agent.snapshot` on WebKit | fixture pages in `emblem-testkit`; unit tests of the script's output; the WebKit live suite (`crates/emblem-web-wk/tests/wk.rs`, by hand) |
| 1b | Frames (`WKFrameInfo`) + snapshot diffs (`since`) | same-origin and cross-origin iframe fixtures |
| 1c | `agent.act` (click, fill, select, check, press, scroll, focus) on WebKit, JS path, with the result line + diff | ARIA combobox, shadow-DOM radio, select state, one-character text kept |
| 1d | Mac trusted-input spike, then its outcome (native path or documented fallback) | a devlog with what WebKit does off screen |
| 1e | `fill_form`, `wait_for` conditions, `handle_dialog`, `find {refs}` | fixtures for each |
| 1f | Host-drawn marks on `screenshot` | pixel test on a fixture |
| 1g | WebView2 side of 1a–1e (CDP isolated world, OOPIF sessions, `Input.*`) | the Windows live suite on the PC (Windows agent or owner); Mac CI stays green |
| 1h | MCP tools and schemas for all of the above, untrusted wrapping for every page-derived string (names, values, console later) | the v1 tests still pass; new tools listed in the README |
| 1i | Benchmark harness: research section 9, tasks 2, 4, 5 and 6 (the ones Phase 1 can do) | results in a devlog; Playwright MCP compared on the same fixtures |

**Estimate (research section 8):** Phase 0 is 3–4 days and Phase 1 about 20–27 days.

## Rules (each one has bitten before)

- **Test worlds only:** `--world <name>` and loopback fixtures (`127.0.0.1`). Never the real profile, never a public site in automated runs.
- **The owner uses this Mac.**
  - Don't drive the owner's apps.
  - Address System Events by your Emblem's pid, never by name.
  - Send no keystrokes unless your Emblem is confirmed frontmost in the same osascript call.
  - The owner's keyboard is Thai: never type text with `keystroke`; use the script socket.
  - Scroll and click events posted to one pid don't reach GPUI.
- **One `CARGO_TARGET_DIR` per worktree** (two worktrees sharing one confuse cargo). Keep disk under 90%.
- **Gates for every PR:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo xtask verify` (commands-complete, parity), `cargo test --workspace --locked`.
  - Timing tests (`rank_perf`, the reader's 4 s bound, the store's 30k-history test) may fail under load. Rerun them alone and say so.
  - The pre-push hook runs `scripts/ci-local.sh`.
- **Mac and Windows in every PR:** fill the PR template's platform section. A new `cfg` goes in `docs/emblem/parity-sites.txt`.
- **Tests drive behaviour, not source text.** Green gates aren't "done": check the real journey in a test world.
- **Heli:**
  - `rm -rf` is hard-blocked.
  - Push and merge need a grant the owner issues, run from the repo's main worktree path.
  - Never work around a Heli block.
- Don't read `~/Secure`.
- Never commit anything with a user name or home path.

## PR protocol (what the reviewer expects)

- **Branches:** one per slice, `mcp2/<slice>` from `main` (or stacked on the previous slice, said in the PR). Title `feat(mcp): …` / `docs(adr): …`.
- **The PR body:**
  - what the slice does;
  - Mac / Windows behaviour;
  - the gate numbers (tests passed/failed/ignored, the command count, the `parity ok` line);
  - what was checked in a live test world and what wasn't;
  - `[decided-by-agent]` calls;
  - a devlog `log/devlog/YYYY-MM-DD-mcp2-<slice>.md`.
- **Review:** the reviewer checks out the branch, reruns the gates, reads the diff against this handoff and ADR-009, and answers in the PR with findings, or "ready for the owner". The owner says "merge #N".

## Open questions left for the owner (don't block on them)

These are research section 10, items 1, 3 and 4. Each has a default, and none is needed for Phase 0–1:
- the real profile (default: only after Phase 3);
- SPI for Mac network (default: a spike only);
- shipping `emblem-mcp` in the bundle (default: not before Phase 3).
