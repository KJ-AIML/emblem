# ADR-012: count the free allowances per session, and refuse user names in agent addresses (amends ADR-011)

- **Status:** **Accepted 2026-12-23 by the owner** ("a"; proposed the same day). Implementation: MCP 3g-iii.
- **Date:** 2026-12-23
- **Decided by:** the Mac controller agent, from the MCP 3g-ii red team (engine twin, real run) `[decided-by-agent]`.
- **Changes:** two rules of ADR-011 decision 1. Everything else in ADR-011 and ADR-010 stands.

## Context

MCP 3g-ii implemented ADR-011 as written, and its red-team twin found two ways data still leaves an agent session without a prompt. Both come from ADR-011's wording, which this controller wrote:

- **A14c, the free allowances.** ADR-011 does not count the first 64 bytes of an address's path or the first 24 bytes of its extra host labels, so that ordinary addresses cost nothing. Those allowances apply to **every** address. An agent can carry 87 bytes in each address that are never counted: 50 addresses sent 4,350 bytes, and the budget counted none. Only the call rate (600 a minute) bounds it, to about 52 KB a minute. ADR-011's "up to 8 KiB in total" does not hold.
- **A15c, the user name in an address.** `http://<data>@site/` puts data in the user-name part, which ADR-011 does not count; the site receives it when it asks for HTTP authentication. 1,500 bytes went out unasked.

Both are pinned "LEAKED" in `crates/emblem-engine/tests/red_team.rs`, so fixing them flips the test.

## Decision

1. **The allowances come from one pool per session.** The free path and label bytes an address would get (up to 64 + 24) are drawn from a **free pool of 16,384 bytes per session**. While the pool lasts, ordinary addresses cost nothing, as today. When it is empty, the allowances are 0, and every path and label byte counts against the per-site budget and the session ceiling (ADR-011). Navigations within an origin the person granted take nothing from the pool, as they cost nothing today.
   - Bound, stated honestly: at most 16 KiB through the allowances plus 8 KiB under the ceiling, so **24 KiB unasked per session**, whatever the call rate.
   - About 190 ordinary navigations of 88 free bytes each use up the pool. A long browsing session will then see more prompts. The audit log shows how often, and the numbers can be tuned.
2. **An address with a user name or password is refused for an agent session.** `tab.navigate`, `tab.new` and a link click whose target has userinfo (`user@` or `user:pass@`) are answered `unavailable`, "addresses with a user name are not opened for agents". No agent needs one, and refusing beats counting: the person never has to judge a credential-shaped address.

## Consequences

- A14c becomes bounded (24 KiB per session), and A15c is blocked. The twin's two pinned rows flip, to HELD and BLOCKED, in the implementing PR.
- Still not solved: data a page's own script sends, once it runs, and data spread thinly within the 24 KiB bound. Prompt injection is contained, not solved.

## Implementation (after acceptance)

One small PR ("MCP 3g-iii"):
- the pool counter beside the per-site totals
- the userinfo refusal in the exfiltration check, before any counting
- table and engine tests
- the red-team twin flipped
- the report updated from the real run
