# 2026-12-26: the agent has Emblem's own mark, not a robot (shared code)

## What landed
- `ui/mark.rs`: `agent_mark`, the peeled sticker with two eyes, drawn as paths like the app's own mark: cream on a dark surface, cobalt on a light one. The owner chose it (I12) from the options in `docs/emblem/design/agent-look/`.
- It stands on the asking pill for an agent's three asks, on the tab's banner, in the toolbar's indicator, before the Agent Space's heading (sidebar and top strip) and in the space menu. The robot icon (`agent.svg`) is gone.
- The banner, the indicator and **Stop** are in the neutral ink and rule colours. They were red, which in Emblem means that something is wrong.
- In words, the Agent Space is "Agent", without the robot emoji. The stored icon did not change; an icon the person chose for that space is still shown.

## `[decided-by-agent]`
- The owner chose the icon. The neutral colours come from the same picture; the words and the places of the banner and the indicator are as ADR-010 has them.
- The amber badge of an agent's ask is gone with the robot. The warnings in the pill keep their amber words.

## The Mac
Shared code, no OS branch: the Mac changes in the same way. Needs a look on a Mac.

## Still open
- Where the banner and the approval sit (the W and K options) was not chosen, so the layout is as it was.
- The space editor's icon grid still offers the robot emoji, and shows it for an Agent Space whose icon was not changed.

## Numbers
- `scripts/ci-local.ps1`: ok; 3,299 tests passed, 0 failed, 33 ignored.
- Looked at in the real app on Windows, in two test worlds: dark and light, a Thai tab title, a 39-character client name (`docs/emblem/design/agent-look/app-i12.png`). Light was a throwaway build with the theme fixed. The approval was a click posted to the test app's own pill.
- Not run: the live WebView2 suite (no web engine code changed), a Mac, the grant prompt, the confirmation bar, the top tab strip and the space menu on screen.
