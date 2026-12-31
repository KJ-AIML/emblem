# 2026-12-31: agents work around the person

The owner asked: while an agent works, may I open its tab or its Space for a moment, or will I be in its way? Measured on 0.1.15 in a test world: looking was fine (an agent clicked in two tabs at the back through 31 tab switches, 122 of 122 clicks arrived). Three things were not.

- A tab an agent clicked in every second went to sleep under it when its time came: only the person's own use counted.
- The person's clicks and keys in the agent's tab and the agent's own went into the page together.
- An agent's question took the keyboard, wherever the person was typing. The next letter went to the card.

## What landed
- **A tab an agent session works in stays awake** (`agent_access::AgentTabs`, asked by every place that puts a tab to sleep by itself: the timer, memory pressure, and the pins of a Space that is left). For 30 minutes after the session's last call there; 5 under a memory warning; 1 when memory is critical. When the session ends, the tab goes by the normal timer from the last call.
- **The person comes first in a tab** (`person.rs`, `script::Router`). Looking and scrolling cost the agent nothing. After a click or a key in the page, what the session would change there waits, and the banner says so: "You're using this tab. claude-code waits until you stop." It goes on by itself when the person has been quiet for 10 seconds, or at once when they go to another tab. After a minute the agent is told that nothing was done. Reading goes on, and so do its other tabs.
- **A question comes up without the keyboard** while the person types, or when it is about a tab that is not on screen (`Browser::ask_takes_keyboard`). It does not end an address that is being typed: it waits until the typing stops.
- **An agent's key stays in the agent's page.** WebKit gives a key that a page made no use of (Esc on most pages) back to the app, which passes it to its first responder: the page the *person* has open. `HostView::on_key_down` stops those.

## Checked in the real app (Mac, a test world, a session with Full access)
| | 0.1.15 | now |
|---|---|---|
| An agent's Esc in a tab at the back | also in the person's page | not there |
| 9 letters typed in a page while a question comes up | 1 arrived | 9 arrived |
| The agent's click after the person clicked in that page | at once | after 9.8 s |
| The same, and the person goes to another tab | - | 0.07 s after they left |
| The agent's clicks while the person only looks | 0.07 s | 0.07 s |
| 122 clicks in two tabs during 31 switches of tab and Space | 0 failed | 0 failed |
| A tab the agent works in, sleep timer at 60 s | slept at 88 s (a plain script) | awake after 96 s; the unused tabs slept |

Not run: a question for one site (`Allow` without Full access) while its tab is at the back; the rule has a unit test. Windows: types of `emblem-web-wv2` only.

## `[decided-by-agent]`
- Only the person's real input counts as use. An agent's clicks and keys are given to the page's view and pass no event monitor, so no guess is needed.
- Ten seconds: a guess at the pause between two sentences.
- A session's calls only. A plain script in a test world is not held: tests drive pages and "the person" in the same tab.
- A fill that has begun when the person clicks runs to its end.
- `emblem-mcp` gives a call that may be held 340 s (was 270). An older `emblem-mcp` still works; its `close_tab` gives up after 10 s, and the tab closes when the person has left it.

## Still open
- Pages at the back run slowly by WebKit's own rule (timers about once a second, no animation frames). Not changed: it costs battery.
- Windows (G-20): a page's keys are not heard, and a click only when it gives the page the keyboard.
