# ADR-010: `emblem-mcp` Phase 3: real-profile consent, scope, and safety model

- **Status:** **Accepted 2026-12-17 by the owner** (proposed 2026-12-16). Implementation follows `docs/plans/2026-12-17-emblem-mcp-phase3-plan.md`; every Phase 3 feature stays off by default (decision 1).
- **Date:** 2026-12-16
- **Decided by:** the builder agent, under the owner's delegation and research section 6 (`docs/emblem/research/2026-12-09-emblem-mcp-v2.md`) `[decided-by-agent]`. The owner accepts or rejects it.
- **Changes:** defines the security, consent, scoping, redaction, and auditing architecture required before `emblem-mcp` may connect to the real profile (Phase 3). When accepted and implemented, this ADR supersedes ADR-004 decision 3 ("test worlds only") **only** for the explicit opt-in modes (`observe`, `act`, `dev`) defined below. ADR-001 invariants R1–R9, ADR-002 (unsafe crates), ADR-004 decision 6 (out of the app bundle until explicitly revisited), R3 (vault `Surfaces::UI` only), and R4 (private tabs invisible on the script surface) remain strictly unchanged.

## Context

Phases 0–2 of `emblem-mcp` v2 (ADR-009) give agents a structured, isolated-world page model, ref-based actions, host-drawn screenshot marks, and debugging tools strictly inside named test worlds (`--world <name>`).

Connecting an AI agent to a person's **real browser profile** changes the threat model fundamentally:

- The real profile holds live authenticated sessions (email, banking, source control, cloud consoles).
- Prompt injection in untrusted web pages (hidden text, faint image text, hostile ARIA labels, console messages, network bodies) is an unsolved problem: **detection is not enough**.
- Competitor browsers (Chrome DevTools MCP / Gemini in Chrome, Atlas, Comet, Dia, Opera Neon) converge on architectural controls: explicit connection consent, visible active-session indicators with an immediate kill switch, origin scoping, logged-out default spaces, browser-enforced confirmations for consequential actions, and strict secret redaction.

This ADR specifies the exact architectural gates Emblem must enforce before any `agent.*` command is allowed on the real profile.

## Decision `[decided-by-agent]`

### 1. Real-world socket stays off by default (R6)

- On the real profile, the script socket remains **disabled by default**.
- Enabling it requires an explicit user toggle in **Settings → Agent access** (off on fresh install, never turned on by CLI flags or environment variables on the real profile).
- Every `agent.*` command (other than `agent.capabilities`) continues to be refused by the engine on the real profile unless both the socket is enabled and the caller holds a valid, user-approved session token for a mode that permits the command.

### 2. Modes per connection

Every MCP connection declares one mode during handshake; the mode cannot be escalated without a new approval sheet:

| Mode | Profile | Allowed capabilities |
|---|---|---|
| `test` | Named test worlds only (`world.is_test()`) | Full Phase 1–2 surface (never the vault, never private tabs). |
| `observe` | Real profile (opt-in) | Read-only tools only (`list_tabs`, `snapshot`, `read_page`, `find`, `screenshot`, `capabilities`, `page_info`, redacted `storage` metadata, redacted `network_requests`). No mutating actions. |
| `act` | Real profile (opt-in) | `observe` plus mutating tools (`open_tab`, `navigate`, `act`, `fill_form`, `handle_dialog`, `close_tab`) restricted to granted origins and subject to consequential-action confirmation. |
| `dev` | Real profile (opt-in) | `act` plus page-world debugging hooks, `console_messages`, response bodies, and isolated-world `evaluate` **only on granted dev origins** (`localhost`, `127.0.0.1`, and `*.test` eligible by default once `dev` is approved; any public origin requires an explicit per-origin dev grant). |

### 3. Connection-approval sheet, session token, and Stop controls

- When a client connects to the real-world socket and sends MCP `initialize`, Emblem pauses the session before any tool call is accepted and presents a native modal sheet displaying:
  - **Client name** (from MCP `initialize` `clientInfo.name` and version)
  - **Peer process identity**: PID, resolved executable path, and OS code-signing identity (macOS `SecCodeCopyGuestWithAttributes` / Windows Authenticode signature, or an explicit "Unsigned binary" warning)
  - **Requested mode** (`observe`, `act`, or `dev`) and default Space scope
  - Three explicit actions: **Allow once** (single tool call), **Allow for this session**, or **Deny**
- Approval mints an unguessable per-session token (32 random bytes, held in memory only, never persisted to disk). Every subsequent RPC on the connection must carry or be bound to that approved session.
- **Persistent visibility and kill switch:**
  - Every tab the agent reads or acts on displays a non-spoofable native **agent banner** at the top of the tab ("Controlled by `<client>` (`<mode>`)") with a **Stop** button.
  - The window toolbar displays an active-agent indicator with **Stop** whenever any real-profile session is live.
  - Clicking **Stop** immediately revokes the session token, cancels in-flight actions, closes the agent's connection, and clears any temporary origin grants.
- **Session lifetime:** an approved session ends after 30 minutes without a tool call, when Emblem quits, when the Mac sleeps or the Windows session locks, and when the profile changes; a new connection always asks again. "Allow for this session" never outlives these.
- **Agent input never reaches Emblem's own UI:** native input the agent causes (Slice 1d: `NSEvent`s delivered straight to a page's `WKWebView`; WebView2 CDP `Input.*`) is addressed to one page's web view only. It can never press, type into, or focus Emblem's chrome: the approval sheet, the agent banner and Stop, the confirmation sheets, the address field, menus or Settings. Those are drawn by GPUI, take only real HID input, and every approval waits for a real person's click or Touch ID / Windows Hello. A test proves an agent-caused event aimed at a sheet's button does nothing.

### 4. Scope: "Agent" Space default and per-session origin grants

- **Default "Agent" Space:** by default, a real-profile session is scoped to a dedicated **"Agent" Space** backed by its own `StoreKey` (`WKWebsiteDataStore` on macOS, isolated WebView2 profile on Windows) so the agent starts **logged out** of the person's personal sessions. Access to existing personal Spaces is opt-in per session in the approval sheet.
- **Origin grants:** each `act` / `dev` session maintains separate `read` and `act` origin sets:
  - Navigating to a new origin is permitted in `observe` (read-only), but mutating actions (`act`, `fill_form`, `handle_dialog`) on an origin outside the `act` set require an explicit origin grant prompt.
  - `dev` capabilities (page-world shims, network bodies, isolated-world `evaluate`) require an origin in the `dev` set.
- **Hard exclusions (unchanged):**
  - Private tabs are never visible, listable, or targetable (R4).
  - Internal `emblem://` pages are never readable or scriptable.

### 5. Consequential actions confirmed by Emblem (with Touch ID / Windows Hello for high-risk sites)

Emblem itself—never the LLM or the MCP client—decides when an action is consequential and blocks execution until the person approves a native confirmation sheet showing the exact target origin, action, and element summary:

- Form submission, or clicking a submit-like control (`type="submit"`, checkout/pay/delete/send/confirm buttons), on any non-test origin.
- Interacting with fields of type `password`, payment (`autocomplete="cc-*"`), or one-time code (`autocomplete="one-time-code"`).
- File upload (`WKOpenPanel` / `DOM.setFileInputFiles`), triggering a download, or answering a browser permission prompt.
- Cross-origin navigation or link click whose URL carries more than **256 bytes** of query string or fragment to an origin **not** in the session's `read` set (data-exfiltration heuristic).
- **High-risk origins** (banking, health, email, or a user-maintained list in Settings) escalate the confirmation sheet to biometric/OS authentication (**Touch ID** via `LocalAuthentication` on macOS; **Windows Hello** on Windows).

### 6. Secrets are never returned

- **Vault (R3):** vault commands remain `Surfaces::UI` only; no agent surface can read or autofill vault secrets without the person's UI action.
- **Form inputs:** `password`, `one-time-code`, and `cc-*` (`cc-number`, `cc-csc`, `cc-exp*`) values are always rendered as `"•••"` in snapshots, `act` summaries, and `find` results.
- **Network & storage (`emblem_primitives::redact`):**
  - `Authorization`, `Proxy-Authorization`, `Cookie`, `Set-Cookie`, and `X-API-Key` / `X-Auth-Token` / `X-CSRF-Token` headers are always redacted to `"•••"`.
  - Cookie values are never returned (`"•••"`; metadata only).
  - Token-looking strings (JWTs, `Bearer`/`Basic` credentials, known API key prefixes, long high-entropy base64 strings) are scrubbed from console messages, URLs, storage values, and network bodies.
  - Bodies of requests to authentication endpoints are redacted on the real profile unless `dev` mode is explicitly granted for that origin.

### 7. Untrusted-content boundaries

- Every page-derived string (snapshots, `act` summaries and diffs, `fill_form`, `handle_dialog`, `find` refs, console messages, network URLs/headers/bodies, storage keys/values, `page_info`) remains wrapped in per-session nonce-delimited `UNTRUSTED PAGE CONTENT` blocks (`<<<BEGIN <nonce>>>> ... <<<END <nonce>>>>`) with control characters stripped.
- Every screenshot remains preceded by `untrusted::IMAGE_NOTICE`.

### 8. Audit log in Settings

- Every real-profile tool call is recorded in a local append-only audit log per world (JSONL, rotated with a strict byte cap, e.g. 8 MiB): timestamp, session id, client name, mode, tool name, tab id, origin, redacted argument summary, user decision (`auto`, `approved`, `denied`, `stopped`), and response byte count.
- **Never logged:** private tabs (invisible by construction), raw secret values, raw password/payment inputs, or raw cookies.
- **Viewer:** visible and clearable in **Settings → Agent activity**.

### 9. Rate limits and explicit non-goals

- Real-profile sessions enforce per-session rate limits in addition to the existing script socket caps (16 connections, 64 in flight, 32 KiB line limit, per-call timeouts, `catch_unwind` under R5).
- **Explicit non-goals (never built on the real profile):**
  - No generic `cdp(method, params)` passthrough.
  - No generic `run_code` or page-world `evaluate` on arbitrary origins (`evaluate`, if exposed at all, is restricted to test worlds and isolated-world execution, or `dev`-granted origins only).
  - No silent background attachment without the approval sheet and tab banner.

## Threat Model Summary

| Threat | Mitigation in this ADR |
|---|---|
| Prompt injection causes agent to exfiltrate email/bank data | Default logged-out "Agent" Space; separate `read`/`act` origin grants; cross-origin > 256 B query/fragment heuristic; non-spoofable tab banner + Stop. |
| Prompt injection tricks agent into clicking "Pay" / "Delete" / "Send" | Emblem-enforced consequential-action confirmation sheet; Touch ID / Windows Hello on high-risk origins. |
| Hijacked agent approves its own request or presses Stop/Allow | Agent input is addressed to a page's web view only; Emblem's sheets, banner and Settings take only real HID input (decision 3). |
| Malicious local process connects to real-world socket | Socket off by default (R6); peer PID + executable path + code-signature verification in approval sheet; per-session random token. |
| Agent harvests cookies, JWTs, or passwords via debug tools | `emblem_primitives::redact` across headers, cookies, storage, console, URLs; `•••` masking for password/OTP/cc-*; vault R3 unreachable. |
| Agent inspects private browsing | Private tabs excluded on `Surfaces::SCRIPT` (R4) and never logged. |

## Implementation Gate

No implementation PR that enables any `agent.*` command on the real profile (`!state.world_is_test`) may be opened or merged until:

1. This ADR is accepted and merged by the owner.
2. Phase 2 (`2a`–`2g`, test worlds only) is complete and verified.
3. Both macOS and Windows consent UI paths (approval sheet, tab banner + Stop, confirmation sheet, Audit log viewer) are scoped and reviewed.
