# 2026-12-26: an approved agent can fill in a form on the real profile (Windows)

## What was wrong
On the real profile on Windows, with Agent access on, a session approved in `act` mode and the site granted, every tool that maps or changes a page answered "not supported by this engine". The gates of ADR-010 were done; the flags behind them were still test worlds only, and no test looked at both.

## What landed
- `emblem-web-wv2`: `agent_snapshot`, `agent_frames`, `agent_trusted_input` and `agent_js_input` are on in every world. Network bodies, console, marks and storage stay in test worlds.
- `real_profile_tests.rs`: the real flags with the real engine, on fakes. It is in `emblem-web-wv2` because only that crate knows its flags; `emblem-testkit` is a dev-dependency there.
- Before that, the ways round the person's yes were closed (shared code):
  - `check`, Space and Enter on a button, and `fillForm` on one, are judged as a click.
  - Enter in a text box asks: a chat box sends with it.
  - A password typed key by key asks.
  - A native key goes only to the element named. A click that would press another control inside the target is refused, in web components too. An option of a list is judged by its words.
  - A frame of another site needs that site's own grant, and is judged for Windows Hello as that site.
  - One yes covers one kind of thing: a call that would fill a password and press a submit is refused.
- `emblem-mcp`: `capabilities` says in words whether acting works, and asks to be called first. Refusals say what still works.

## Numbers
- `scripts/ci-local.ps1`: ok, 3308 passed, 0 failed, 34 ignored.
- Red team's engine twin: 43 attempts, none leaks (5 new). The table in `docs/emblem/redteam/2026-12-22-mcp3g.md` is still the 38 of that day.
- Live WebView2 suite: 31 of 31 before the last review fixes. After them its 4 agent tests ran again, 82 checks; the other 27 did not.
- A whole form through the real `emblem-mcp --mode act` in a test world, in Thai: filled and read back. Submit declined by click and by Space: nothing reached the server. Allowed once: it got the form once.
- 13 breakages on purpose (each flag, origin, mode, each new rule): every one failed a test.
- An independent review, two rounds: four holes, then three leftovers. All fixed or listed below; the last fixes were not reviewed again.

## `[decided-by-agent]`
- Enter in any text box is held, though ADR-010 names only submits: Emblem cannot tell a chat box from a note. Writing with `fill` does not ask.
- Two expectations in `consequence.rs` were reversed to the stricter side: Enter on a checkbox in a form, which submits in Chromium, and typing into a submit button.
- A real checkbox is ticked without asking, whatever its label says.
- A frame that has no origin (sandboxed) is refused, not judged as the page around it.

## The Mac
Its flags did not change; from the code it reads and does not act on the real profile (#175). The shared scripts and rules changed for its test worlds and were not run on WebKit.

## Still open
- Rich text editors: filling sets their text behind their back, so an editor that keeps its own copy can drop it. Next PR.
- Files cannot be uploaded: a proposal follows.
- Submit-like words are English only, and a page's own `confirm()` is answered without asking (#176).
- Second locks still closed on the real profile: marks, storage, network bodies, console.
- A web component with a closed shadow tree hides what is in it: only its own tag, type and name are judged.
