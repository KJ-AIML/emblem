# 2026-12-26: an agent sees and clicks only the frames of its own tab (Windows)

## What landed
- `emblem-web-wv2/src/agent.rs`: `Target.getTargets` lists the out-of-process frames of **every** tab. The agent commands took all of them as the tab's own. Now only a frame whose parent chain leads to this tab's page counts; one that names no parent, or an unknown one, is left out.

## What was wrong
On Windows, in a test world, or in the real profile with Agent access on and a session approved: a snapshot of one tab also held the frames of another site that sat in other tabs, with the text typed in them, and `agent.act` clicked in them. Private tabs were included, both ways (R4). Found while testing #114; the new live test showed it for five tabs, two of them private.

## Numbers
- The new live test failed 21 of 35 checks before the fix and passes after it. It covers a frame of this site inside a frame of another site, too.

## `[decided-by-agent]`
- When WebView2 does not say what a frame is in, the frame is left out: an agent may miss a frame, never see a stranger's.

## The Mac
Not needed: `getTargets` is only used by `emblem-web-wv2`; WebKit's frames come from the web view itself. Not run on a Mac.

## Still open
- The code is in the tag `v0.1.5` too. Whether to publish a new build is the owner's call.
