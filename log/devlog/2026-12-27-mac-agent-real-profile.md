# 2026-12-27: an approved agent can act in pages on the real Mac profile (#175)

The owner's decision of 2026-12-27, the same as on Windows (2026-12-26). ADR-010's gates do not change.

## What was wrong
- With Agent access on, a session approved in `act` mode and the site granted, `agent.act` and `agent.fillForm` answered "not supported by this engine" on the real Mac profile: frames, trusted input and JS input were test worlds only.

## What landed
- `emblem-web-wk`: `capabilities_for(world)` is a function of its own, as on Windows. `agent_frames`, `agent_trusted_input` and `agent_js_input` are on in every world. Screenshot marks stay in test worlds; bodies and the native console do not exist on the Mac.
- `real_profile_tests.rs` is one file for both systems: `emblem-web-wk` includes the Windows crate's, with its own flags. It covers the session, its mode, the site, another site's frame, private and unshared tabs, Stop, and what waits for the person.
- The Mac finds a page's frames with a small script in the isolated world of each page. On the real profile it is put in only when Agent access was on at launch (the socket opens only then), and never in a private tab. The app tells the engine once at launch (`set_agent_access`); Windows needs no such script, so there it does nothing.

## Numbers
- `scripts/ci-local.sh`: ok, 3,532 passed, 0 failed, 164 ignored.
- Live WebKit agent tests: 9 of 9, 130 checks.
- The 8 real-profile tests pass with the Mac's flags. Broken on purpose (frames off, input off, marks on): each time at least one failed.
- Clippy for Windows on `emblem-web-wv2`: clean.

## `[decided-by-agent]`
- Agent access turned on while Emblem runs needs a restart for frames too, as it already does for the socket. Turned off, the script stays in new pages until the restart: it only says "this frame is here" to Emblem, and every session has ended.

## Not run
- The real profile: tests stay in test worlds. The owner tries it with the first build that has this.

## Still open
- #183: a click that opens a page's question answers "timed out".
- After a click the Mac answers at once and does not wait for the page to move (G-14).
