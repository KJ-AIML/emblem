# ADR-009: `emblem-mcp` v2: page model, refs, capability flags (test worlds)

- **Status:** Proposed 2026-12-14
- **Date:** 2026-12-14
- **Decided by:** the builder agent, under the owner's delegation and the 2026-12-14 handoff (`docs/plans/2026-12-14-emblem-mcp-v2-handoff.md`) `[decided-by-agent]`. The owner accepts or rejects it.
- **Changes:** extends ADR-004 (`apps/emblem-mcp`) with a structured page model, stable element refs, ref-based actions, host-drawn screenshot marks, `agent.*` engine commands (`Surfaces::SCRIPT`), and engine `Capabilities` flags for Phase 0 and Phase 1, **in test worlds only**. Nothing in ADR-001 (R1–R9), ADR-002 (unsafe crates), or ADR-004 decision 3 (test worlds only) or decision 6 (out of the app bundle) is weakened or superseded.

## Context

`emblem-mcp` v1 (ADR-004) ships eight fixed tools (`open_tab`, `navigate`, `read_page`, `wait_for`, `screenshot`, `list_tabs`, `find`, `close_tab`) over the script socket of a named test world. It can open pages, read flat text, search, and take screenshots, but it cannot represent interactive page structure, act on elements reliably, or report platform capability differences between macOS (WKWebView) and Windows (WebView2).

The 2026-12-09 research (`docs/emblem/research/2026-12-09-emblem-mcp-v2.md`) established that:

- Agents perform best on a compact accessibility-style tree with stable element refs, ref-based actions that return a one-line result plus a short diff, and screenshots as an optional supplement.
- Playwright's ARIA snapshot and role/name computation are pure injected JavaScript (Apache-2.0), not CDP-dependent, so one implementation can run in Emblem's existing isolated script worlds (`WKContentWorld` `"Emblem"` on macOS; a CDP isolated world on WebView2) where the page cannot observe or forge refs.
- Platform introspection depth differs between macOS and Windows (public WKWebView API cannot inspect subresource network bodies or console output, and Windows does not yet have the script pipe, #17). Capability flags in `emblem_engine::ports::Capabilities` make those differences explicit and machine-readable.

Real-profile access, user consent UI, origin grants, and audit logging (Phase 3) require a separate ADR and the owner's explicit approval. This ADR covers **Phase 0 and Phase 1 only, in test worlds only**.

## Decision `[decided-by-agent]`

1. **Scope: Phase 0 and Phase 1 only, in test worlds only.**
   - Phase 0 adds this ADR, engine capability flags, the `agent.*` command family skeleton, the MCP `capabilities` tool, and parity registry rows.
   - Phase 1 adds the isolated-world page model (`snapshot` with refs, frames, and host-side diffs), ref-based actions (`act`, `fill_form`), richer `wait_for` conditions, `handle_dialog`, `find` with refs, host-drawn marks on `screenshot`, WebView2 parity for those commands, MCP schemas/untrusted wrapping, and the Phase 1 benchmark harness.
   - Phase 2 (console, network, storage, `page_info`, `evaluate`) starts only after Phase 1 is merged and benchmarked.
   - Phase 3 (real profile, consent sheets, origin grants, Touch ID confirmations, audit log) requires a new ADR and the owner's explicit go. **Nothing in this ADR may reach the real profile**: ADR-004 decision 3 and R9 stand unchanged.

2. **Page model: ported Playwright ARIA role/name and snapshot logic in an isolated world.**
   - Port Playwright's role/name computation and ARIA-snapshot logic (Apache-2.0) into Emblem's injected script.
   - Preserve Playwright's Apache-2.0 copyright and license header in every ported file, and add Playwright to the hand-kept section of `THIRD_PARTY_NOTICES.md` (outside the generated crate markers, because `scripts/notices.sh` only rewrites Rust crate sections). `cargo deny` and `scripts/notices.sh --check` must stay green.
   - Execute the script in Emblem's isolated world: `WKContentWorld` `"Emblem"` on macOS, and a CDP isolated world on WebView2. The page's main world cannot read, mutate, or forge the ref table or snapshot machinery.
   - Refs are `e<N>`, scoped to `(tab, document)`. A document navigation or frame reload invalidates prior refs; using a stale ref returns a clear error (`stale-ref: take a new snapshot`). Within a live document, refs survive DOM re-renders when an element's role and accessible name are unchanged.
   - Snapshots support `interactive | full` modes, optional subtree `ref`, frame traversal (`WKFrameInfo` on macOS, OOPIF CDP sessions on Windows), `max_chars` with an explicit truncation marker, and host-side `since` diffs. Selected-option state, form state, and single-character text are always preserved.

3. **Engine commands: `agent.*` family with `Surfaces::SCRIPT` only.**
   - Every new browser capability is an engine command in the `agent.*` family (following `<entity>.<verb>`: one dot, camelCase verb, no underscore) with `Surfaces::SCRIPT` only.
   - Commands go through `Engine::execute` and the existing script socket caps (16 connections, 64 in flight per connection, 32 KiB line limit, `catch_unwind` under R5).
   - R3 (vault commands are `Surfaces::UI` only) and R4 (private tabs never appear on the script surface) remain enforced by construction.
   - **No generic `evaluate`, `cdp`, or `run_code` tool** is exposed in Phase 0–1.

4. **Capability flags in `emblem_engine::ports::Capabilities`.**
   - Platform and engine capabilities for `emblem-mcp` v2 live on `emblem_engine::ports::Capabilities` and are filled per engine. Because `emblem-web-wv2` constructs `Capabilities` with a full struct literal, every new flag must be decided explicitly for both macOS and Windows.
   - The MCP `capabilities` tool queries the engine and reports the active engine, OS, mode (`test`), and per-capability fidelity so clients know what is supported without guessing.
   - On macOS, Emblem competes on accuracy and safety rather than subresource network depth (public WKWebView API cannot see subresource traffic). On Windows, engine-side commands can be built and tested against WebView2, while MCP reachability waits on the Windows script pipe (#17, parity entry `G-05`).

5. **Mac trusted input: native `NSEvent` path (proven by Slice 1d spike) with honest `isTrusted:false` fallback.**
   - The Slice 1d spike (`agent_trusted_input_offscreen_spike`) empirically verified that in-process AppKit `NSEvent`s (`mouseDown:`/`mouseUp:`, `mouseMoved:`, `keyDown:`/`keyUp:`) delivered directly to a `WKWebView` produce `event.isTrusted === true` in all 6 hosting states — visible, hidden in window (`setHidden(true)`), detached (`window == None`), offscreen never-ordered `NSWindow`, offscreen `orderBack` (`alpha = 0`), and brand-new never-attached tab — without selecting the person's tab, unhiding the view, or activating the app.
   - `agent.act` on macOS uses this native trusted path (`is_trusted: true`, `agent_trusted_input: true` in test worlds) for main-frame `click`, `dblclick`, `hover`, and `press` actions (with an isolated-world `elementFromPoint` hit-test before native pointer actions so obscured targets report `"obscured: ..."` instead of clicking an overlay).
   - Actions better handled atomically in the isolated world (`fill`, `select`, `check`, `scroll`, `focus`), subframe refs (`f<M>:e<N>`), zero-area elements, and unrecognized key names fall back cleanly to isolated-world JavaScript events and explicitly report `is_trusted: false`.
   - Emblem **never** selects another tab to make input work on macOS, because switching the selected tab changes what a person sees.
   - On Windows, `agent.act` uses WebView2 CDP `Input.*` (trusted input, Slice 1g).

6. **Host-drawn marks on screenshots.**
   - Set-of-marks overlays (`screenshot` with `marks: true`) are rendered in Rust directly onto the PNG image bytes, never injected into the DOM.
   - Pages cannot detect the overlays (avoiding anti-bot regressions) and cannot spoof or hide labels inside page content.

7. **`emblem-mcp` stays out of the app bundle.**
   - ADR-004 decision 6 and R6 remain unchanged: `cargo xtask bundle` does not ship `emblem-mcp`. The shipped Emblem binary and bundle size are unaffected.

8. **Explicit non-goals for this ADR.**
   - WebMCP page tools, React/Vue component inspectors, script sources, and performance traces (Phase 4).
   - Console, network, storage, `page_info`, and `evaluate` (Phase 2).
   - Real-profile access, session consent UI, origin grants, Touch ID confirmations, and audit logging (Phase 3).

## Threat model (test worlds)

Even in a test world, web pages loaded by the browser are **untrusted input**. A malicious or adversarial page (including the Phase 1 injection red-team fixtures) may attempt to hijack the agent via hidden text, faint text visible only in screenshots, instructions stuffed into `aria-label` / `alt` / `title` / form values / dialogs, or forged delimiter markers (`<<<END ...>>>`).

Controls in Phase 0–1:

- **Profile isolation (R9, ADR-004 decision 3):** `emblem-mcp` requires `--world NAME` (a valid test-world name) and refuses the real profile and the unnamed `dev` world before touching any socket. The engine enforces this too: every `agent.*` command except `agent.capabilities` is unavailable outside a test world (`!state.world_is_test`), so no other script-socket client on an opted-in real profile can invoke them. Automated runs target loopback fixtures (`127.0.0.1`), never public sites or the real profile.
- **Local peer authentication:** the script socket and `emblem-mcp` verify the peer user id (`getpeereid` on Unix) before exchanging bytes, and enforce the socket's existing connection, in-flight, and line-size caps.
- **Untrusted content framing:** every page-derived string returned by any MCP tool — page text, titles, URLs, accessibility names, element values, dialog text, snapshot trees, and action diffs — is wrapped in a per-block nonce-delimited `UNTRUSTED PAGE CONTENT` block. Screenshots are preceded by the untrusted-content warning.
- **Isolated world & host-drawn marks:** snapshot extraction, ref storage, and screenshot mark rendering happen outside the page's main JS world and DOM, so a page cannot forge refs, tamper with the ref map, or detect host-drawn overlays.
- **No vault, no private tabs, no arbitrary execution:** R3 keeps vault commands `Surfaces::UI` only; R4 hides private tabs from `Surfaces::SCRIPT`; fixed `agent.*` commands prevent arbitrary script or CDP execution.

**Residual risk:** prompt injection is unsolved at the LLM layer. Framing and isolation limit what a misled agent can see or do, and test-world confinement guarantees that a compromised run cannot touch a person's real logins, history, tabs, or vault.

## What v1 keeps

`emblem-mcp` v2 is an additive evolution of v1 inside `apps/emblem-mcp`:

- **Standalone binary crate** (`apps/emblem-mcp`, `Class::Binary`), hand-written JSON-RPC 2.0 over stdio, no MCP SDK, no async runtime, `unsafe_code = "forbid"`, excluded from the app bundle.
- **Test-world-only startup gate** (`world.rs`: `--world NAME` required; `dev`, real profile, and invalid names refused with exit status 64 before any socket lookup).
- **Socket security** (`link.rs`: peer uid check, `$TMPDIR` fallback rules, bounded deadlines).
- **Nonce-delimited untrusted wrapping** (`untrusted.rs`) for all page-derived text and the screenshot warning.
- **All eight v1 tools remain supported and backward-compatible:** `open_tab`, `navigate`, `read_page`, `wait_for`, `screenshot`, `list_tabs`, `find`, `close_tab`. Phase 1 extends them additively (e.g. `navigate` history/reload, `read_page` Markdown format, `wait_for` conditions, `screenshot` element/marks, `find` refs) without breaking v1 callers or tests.
- **Existing v1 safety limits:** 64-tab cap, URL scheme/length checks, 5 MiB screenshot cap, bounded titles/URLs/read lengths, and `find` always clearing highlights on exit.

## Alternatives considered

- **Writing role/name and ARIA snapshot logic from scratch.** Rejected: HTML/ARIA accessible-name computation (`accname`) and shadow-DOM/iframe edge cases are subtle and well-tested in Playwright's Apache-2.0 injected script. Porting with proper attribution is faster and more accurate on WebKit.
- **Using CDP `Accessibility.getFullAXTree` on Windows and a separate implementation on macOS.** Rejected: would produce two divergent tree formats and ref semantics across OSes. One isolated-world JS snapshot gives identical output and ref behaviour on both engines.
- **Drawing set-of-marks overlays in the page DOM.** Rejected: pages and anti-bot checks can detect injected DOM nodes and styles, and page CSS/JS can obscure or forge them. Drawing marks in Rust on the PNG avoids both.
- **Opening the real profile in Phase 1 behind a flag.** Rejected: without Phase 3's consent UI, origin grants, consequential-action confirmations, and audit log, an agent on the real profile violates the security model in the 2026-12-09 research.
- **Exposing a generic `evaluate` or `cdp` tool in Phase 1.** Rejected: widens the attack surface and bypasses structured ref-based auditing before the Phase 2/3 policy boundaries exist.

## Consequences

- `apps/emblem-mcp` grows incrementally across slices 0b–1i while keeping all v1 tests green at every slice.
- `emblem_engine::ports::Capabilities` gains v2 agent capability flags (Slice 0b), requiring explicit per-platform values in both `emblem-web-wk` and `emblem-web-wv2` and matching rows in `docs/emblem/parity-mac-windows.md`.
- `THIRD_PARTY_NOTICES.md` will gain a hand-kept Playwright (Apache-2.0) notice when the ported snapshot script lands (Slice 1a); `cargo deny` and `scripts/notices.sh --check` remain required gates.
- Every Phase 1 slice is reviewed against this ADR and the handoff before merge. Real-profile support waits for a future ADR (Phase 3).
