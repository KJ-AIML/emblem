# ADR-015: Full access for an agent session (amends ADR-010, ADR-011 and ADR-012 for that choice only)

- **Status:** **Accepted 2026-12-30 by the owner** ("เอาตามนี้ เริ่มทำ Full access ฝั่ง Mac เลย", to the table below). macOS first; Windows later.
- **Date:** 2026-12-30
- **Issue:** #211
- **Changes:** what an approved session is asked about, only when the person picks **Full access** for it. Every other session keeps ADR-010 to ADR-012 word for word.

## Context

ADR-010 to ADR-012 make an agent ask for each site, each submit, each download and each address that carries data, and end the session after 30 minutes without a call. That is right for an agent that visits an unknown page. For the owner's own long jobs it stops the work every few minutes, and a person who answers forty bars in an hour stops reading them. They asked for one click, then hours of work.

## Decision

**Settings › Advanced › Offer Full access to agents** (`agent_full_access`, off by default). While it is on, the approval sheet has one more button, **Full access**, when the mode is Act or Dev. In a session that got it:

| | |
|---|---|
| Any site: click, fill in, submit, download, developer tools (in Dev mode) | not asked |
| Ends after no call for | 8 hours, not 30 minutes |
| Paying, passwords, payment fields, one-time codes, file uploads | asked each time, as before |
| Bank, email and health sites (the built-in list and the person's own) | **Allow** and Touch ID at the first use of each site, reading too; then as any other site until the session ends |
| Private tabs, saved passwords, Emblem's own pages, other spaces | out of reach, as before |

1. **Only the sheet's own button gives it**, as ADR-010 decision 3 has it for every approval. The engine grants it only if the setting is on, the approval is not **Allow once**, and the mode is Act or Dev. The mode is never raised above what the agent asked.
2. **The setting off takes it back** from live sessions at once. They go on as ordinary ones, with nothing they had proved.
3. **What counts as paying:** a submit, a click or Enter on something whose name has a money word (English or Thai), that is a payment field, whose form goes to an address with a word like `checkout` or `payment` in its path, or that is on a page with such an address. A page's own question with a money word asks too.
4. **A site is proved per registrable domain and kind:** proving `mail.google.com` (email) does not open `pay.google.com` where the person listed that one. A frame of such a site inside another page asks as well. After the proof the call is judged again from the start, so a first click that pays also asks for the payment, and a page that moved to another bank meanwhile asks for that one.
5. **What stays:** the banner on each tab, the toolbar's indicator and **Stop** (they say "full access"), Agent Activity (every call, and that the session had it), the rate limits, no user names in addresses, the end of the session when the Mac sleeps or locks, the profile changes, Emblem quits or Agent access is turned off.

## The risk the person accepts

An agent that reads a page written to mislead it can, in such a session and without a question: send, post or delete as the person on any ordinary site they are signed in to in the spaces they turned on, download files, and carry what it read to another site, without the bounds of ADR-011 and ADR-012. Settings says so beside the switch. `full_access_gives_an_injected_agent_only_what_the_person_was_told` in `crates/emblem-engine/tests/red_team.rs` holds the list both ways: what gets through, and what never does.

## Known gaps

- Paying is read from words and addresses. A one-click purchase on a page that says none of them ("Get it", on `/item/42`) is not seen. "Subscribe" alone is not counted: it is mostly newsletters.
- An act that lands on a bank's page answers with that page's outline once, before the site was asked for. The next call asks.
- A bank's frame inside another site's page is asked for before the agent acts in it, not before a snapshot of the page reads it.
- A link to a bank opens without a question; reading what it shows asks.

## Left out

- Windows: the button and the switch are not shown there until Windows Hello's half is tested on a PC (parity `G-05`).
- Remembering Full access for next time. Each session is approved by the person.
