# 2026-12-30: Full access for an agent, one click for hours of work (#211)

The owner wanted to leave an agent at work without answering a bar for every site and every submit. With Settings › Advanced › Offer Full access to agents on (off by default, macOS only for now), the approval sheet has a fourth button, **Full access**. The rules and the accepted risk are in `docs/decisions/ADR-015-agent-full-access.md`.

## What landed
- **`emblem-domain`:** `under_full_access` says which consequential actions still ask: secrets, payment, files, permissions, and a submit or click that pays. Paying is read from the button's words, where its form goes, and the address of the page.
- **`emblem-engine`:** the grant sits beside a session's origins (`SessionOrigins::full`). A call that uses the page of a bank, an email or a health site is held before anything is read, as `Consequence::Site`. Allow and Touch ID open that site for the session, and the call is then judged again from the start under the reply its caller already holds.
- **The app:** the button, "act, full access" on the banner and the indicator, 8 idle hours instead of 30 minutes, the switch in Settings with its warning.
- **`emblem-mcp`:** tells the agent what it was given and what still asks, and waits long enough for a read that is held.

## `[decided-by-agent]`
- The button stands apart on the left and is never the bright one. The other three stay where people know them.
- Not offered for Observe: reading never asked for anything.
- A question about a whole bank site has **Allow for this session** on its button, not **Allow once**, because that is what it does.
- "Confirm" on a checkout page counts as paying even though the button does not say so. "Subscribe" alone does not: it is mostly newsletters.
- "Donate", "Withdraw", "Top up" and "บริจาค" ask here, though ADR-011's list does not have them.
- Turning the switch off takes Full access from live sessions at once. They go on as ordinary ones.
- An idle session's end now reads "too long without a call" in Agent Activity: it is no longer always 30 minutes.

## Still open
- Windows (`G-05`): no switch and no button until Windows Hello's half is tested on a PC.
- The gaps ADR-015 lists: a one-click purchase that never says so, and the outline an act answers with when it lands on a bank's page.
- A session still ends when the Mac sleeps or the screen locks, with Full access too. The owner decides whether that should change.
