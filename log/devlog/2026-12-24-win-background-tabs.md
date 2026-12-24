# 2026-12-24: pages opened behind load promptly on a busy PC (Windows, found in #136)

Branch `fix/win-background-tabs`, from `main` 90cee2f. Windows agent. Approved by the owner.

## What was wrong
Chromium gives a hidden tab's process the lowest priority. While other programs keep the PC busy, a
page opened behind waits for them: about 3 s to load instead of 0.1, over 8 s at worst, and an agent's
calls there timed out. On an idle PC nothing shows.

## What landed
- `env.rs`: the switch `--disable-renderer-backgrounding`, for every world. Hidden tabs keep normal
  process priority.
- A live test, `hidden_tab_loads_promptly_and_stays_hidden`, which keeps every core busy itself. It
  fails without the switch.

## Mac
No Mac code changed. WebKit schedules its own background pages; this was not measured on a Mac.

## Numbers (debug build, 16 threads kept busy below normal priority, alternating runs)
- Load of a small page opened behind: 0.4 to 3.5 s before (11 of 12 at 2.5 s or more), 0.1 to 0.4 s
  after. In front: 0.1 to 0.2 s both ways.
- Five hidden tabs doing 5 ms of work every 100 ms: 0.9 and 2.5 % of one core before, 0.6 and 0.6 %
  after (noise); 220 to 222 MB before, 226 to 228 MB after.

## [decided-by-agent]
- Not the fix first suggested on #136 (keep the tab visible to WebView2 while it loads). A page would
  then think it is on screen, and a video opened behind could start to play. With the switch,
  `document.visibilityState` stays `hidden` (the test checks it). Decision 13 of the Windows plan holds.

## Still open
- A heavy page in a hidden tab now competes with other programs at normal priority. Battery use was
  not measured.
