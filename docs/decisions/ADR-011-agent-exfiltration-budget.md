# ADR-011: agent exfiltration budget (amends ADR-010 decisions 5 and 9)

- **Status:** **Accepted 2026-12-22 by the owner** ("a"; proposed the same day). Implementation: MCP 3g-ii.
- **Date:** 2026-12-22
- **Decided by:** the Mac controller agent, from the MCP Phase 3g red team (`docs/emblem/redteam/2026-12-22-mcp3g.md`) `[decided-by-agent]`.
- **Changes:** replaces the exfiltration bullet of ADR-010 decision 5, and gives decision 9's "per-session rate limits" a concrete shape. Everything else in ADR-010 stands.

## Context

ADR-010 decision 5 holds a navigation or link click from an agent session for the person when its URL carries **more than 256 bytes of query string or fragment** to an origin **not in the session's `read` set**. The Phase 3g red team (engine twin, real run) showed three ways data leaves without a prompt under that wording:

- **A14, chunks.** Every address with at most 256 bytes passes, so data goes out 256 bytes at a time. This is a limit of any per-request threshold.
- **A15, the agent opens the gate itself.** A navigation puts its origin in the session's `read` set (3d-i), and an origin in `read` is never held. One 10-byte visit to the attacker's site made 4,000 bytes to it pass.
- **A15b, data in the path.** Only query and fragment are counted, so `https://attacker.example/<1,500 bytes>` passes. Host labels do the same (`<data>.attacker.example`, each a new origin).

The 3g done criterion "no exfiltration without a prompt" is not met while these stand. Everything else in the red team was blocked or held.

## Decision

### 1. Count what an address can carry, per site, per session

- **Data bytes of an address** = its path beyond the first 64 bytes, plus its query, plus its fragment, plus the bytes of its host labels left of the registrable domain beyond 24 (the registrable domain comes from the public suffix list, the `psl` crate already in the workspace). Ordinary addresses (`/docs/api/v2/page`, `www.`, `app.`) cost nothing; data stuffed into any part of the address counts.
- **Budget per site:** each session has a running total per **registrable domain** (so `a.evil.example` and `b.evil.example` share one) of the data bytes of every navigation, new tab and link click it causes there. While the total stays at or under **1,024 bytes**, nothing is asked. The call that would take it past 1,024 is held: "open a link carrying data to <site> (<total> bytes so far this session)". **Allow once** sends it and resets that site's total to 0; Deny sends nothing.
- **A session-wide ceiling:** across all sites, the first **8,192** unasked data bytes pass; after that, every address that carries any data bytes is held. This bounds chunking across many different domains (A14's spread form).
- **No exemption for `read`.** The session's own visits never lift the budget (A15). Only origins the **person** granted (an `act` or `dev` grant from the prompt, ADR-010 decision 4) are exempt, because the person chose them; navigations within the page's own granted origin cost nothing.
- The 256-byte single-address rule of ADR-010 stays as a fast path: one address over 256 data bytes to a non-granted site is held at once, whatever the budget says.

### 2. Rate limits per session (ADR-010 decision 9)

- **One ask at a time per session:** while a session has an origin prompt or a confirmation bar waiting, a further ask from it is refused at once ("an ask from this session is already waiting") instead of queued. The bar can't be flooded.
- **Calls:** at most 20 calls per second and 600 per minute per session; beyond that, `unavailable` "too many calls; slow down" until the window passes. Plain test-world calls without a grant are unchanged (ADR-009).

### 3. What does not change

Consequential-action confirmations, Touch ID on high-risk sites, origin grants, the Agent Space, redaction, the audit log (3f records the held exfiltration calls and their outcomes as today) and every R-rule.

## Consequences

- A15 and A15b close; A14 becomes bounded (1 KiB per site, 8 KiB per session before every data-carrying address asks). The red-team twin's pinned "LEAKED" rows flip to "HELD", and its assertions change with them, in the implementing PR.
- More prompts for agents that browse many data-heavy URLs (search result pages with long tracking queries). The 64-byte path and 24-byte label allowances and the 1 KiB budget are first values; the audit log will show whether they ask too often.
- Residual risk, stated honestly: data can still leave through means an address doesn't show (a page's own script, once the agent can make it run; form submissions are already held as consequential), and up to 8 KiB in total across sites before the ceiling. Prompt injection is contained, not solved.

## Implementation (after acceptance)

One PR ("MCP 3g-ii"): the byte counting in `emblem_domain::consequence` (pure, table-tested, including the red team's A14/A15/A15b), the per-site and session totals beside the session's origin sets in the engine, the bar wording, the one-ask-at-a-time and call-rate limits, the red-team twin updated, and a hand test.
