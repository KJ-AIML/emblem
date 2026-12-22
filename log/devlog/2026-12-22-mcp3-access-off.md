# 2026-12-22: MCP 3, turning Agent access off ends every session at once

Branch `mcp3/access-off`, based on `mcp3/3f` (PR #129). It closes the gap 3f left in "Still open": ADR-010 decision 3 says a session ends when Agent access goes off. Before this change the engine refused the session's calls and wrote its `ended` record, but the app's script router kept the session. The banner and the toolbar indicator with **Stop** stayed on screen, and the connection stayed open holding a dead grant.

## What landed
- **The window looks at the setting after every call and event** (`Browser::settle` → `wiring::agent_access_now` → `AgentBoard::access`). The board remembers the last value it saw. Only an on→off change acts. Off→off, off→on and on→on do nothing. A test world's sheet sessions are not tied to the setting, which is off there, so they stay while it merely stays off.
- **On→off is Stop for every live session**, through the same path as sleep, lock and a profile switch (`agent_sessions_ended`, shared with `end_agent_sessions`):
  - the board ends every live session (no indicator, no banner) and clears the whole bar: the approval sheet, the grant prompt and the confirmation bar;
  - the router gets `Wake::Stop((None, SessionEnd::AccessOff))` → `Router::stop_all`. It revokes every session and answers each waiting request `unavailable` with the new `script::AGENT_ACCESS_OFF`, "Agent access was turned off". The last answer closes the connection. A connection with nothing waiting is closed at once;
  - the router's `Ended` news reaches `Engine::end_agent_session(session, AccessOff)` as before. That answers the session's origin asks (`AGENT_ORIGIN_SESSION_ENDED`) and held calls (`AGENT_CONFIRM_SESSION_ENDED`), and drops its origins and scope.
- **The approval sheet's asks are denied** (`Engine::deny_agent_session_asks`, new): every `agent.requestSession` still waiting is answered `unavailable` "Agent access was turned off", with no session and no record. Otherwise a late **Allow** would make a session that every call refuses. The engine calls it on the real profile when the setting is off (inside `drop_agent_origins`). The app calls it on on→off in any world.
- **One `ended` line per session.** On the real profile the engine writes it when `settings.set` turns access off (`drop_agent_origins` → `audit_end_all`) and takes the session off its live list. The app's Stop path for the same session then finds nothing to write (`audit_ended` needs a live session). In a test world the engine does not act on the setting, so the app's path writes the only one. Both cases are tested.
- `cmds::AGENT_ACCESS_OFF` is `SessionEnd::AccessOff.words()`, the log viewer's own words, so the text exists once. `script::AGENT_ACCESS_OFF` is that constant, next to `AGENT_SESSION_STOPPED`.

## `[decided-by-agent]`
- **Pending session asks are denied too, not only the asks of live sessions.** The brief named the bars "for them". A sheet still open when access goes off would otherwise mint a dead session on **Allow**: the same bug, one step later.
- **The denial says why**: "Agent access was turned off", not "the person denied this agent session". The code is still `unavailable`, as for a denial.
- **The detection lives in the window (`AgentBoard::access`), not the engine.** The router and the board are the app's. The engine's real-profile behaviour (refuse calls, drop grants, log `ended`) is unchanged.
- **A profile switch from a profile with access on into one with it off** is seen as on→off after the switch. By then the switch has already ended everything, so the board has nothing left, `stop_all` stops nothing and the log gets nothing more (the `ended` lines say `profile-switch`).
- **A request can slip in.** The Stop reaches the router through its channel, as **Stop** does. A request already queued on the socket before that runs first: the engine refuses it on the real profile, and in a test world it runs under its mode. This is the same window as for **Stop**.

## What Windows does
There is no script socket and so no session there (`G-05`). The window's look at the setting (`AgentBoard::access`, `wiring::agent_access_now`, `Browser::settle`) is shared code that finds nothing to end. `Router::stop_all` and its answer are `cfg(any(unix, test))` like the rest of `script.rs`. The new tests compare `closes_after` with `cfg!(unix)`, as #120's tests do. `parity-sites.txt`: `apps/emblem/src/script.rs` 57 → 59, for those two test asserts. `G-05` in `parity-mac-windows.md` says what each platform does.

## Tests (new)
- `agent_session`: `agent_access_turned_off_ends_every_session_and_clears_the_bar`. Off→off keeps the sessions and the bar (a test world), off→on and on→on change nothing, and on→off ends both sessions and empties the banner and the bar (session, origin and confirm asks). A second off does nothing.
- `script`: `agent_access_off_stops_every_session_with_its_own_answer`. Two sessions and a waiting request: both are revoked, the request is answered `AGENT_ACCESS_OFF` (`unavailable`) and closes A's connection (on unix), B is closed at once, and the news is two `Ended { AccessOff }`.
- `script`: `agent_access_turned_off_ends_every_session_through_the_apps_glue`. The real engine, `AppHost` with a world folder, the router and the board, in a test world. Two sheet-approved sessions, one waiting on its origin ask, and a third agent's ask in the sheet. `settings.setForTest` is sent off (nothing ends), then on (nothing), then off. Everything ends: the board is empty, the waiting request gets `AGENT_ACCESS_OFF` and closes its connection, the other session's connection is closed, the sheet's ask gets `AGENT_ACCESS_OFF` and binds nothing, and `agent-activity.jsonl` holds exactly one `ended` per session, `agent-access-off`.
- engine `agent_activity`:
  - `agent_access_off_ends_each_session_once_and_answers_the_sheets_ask` (real profile): `settings.set` off answers the waiting ask `AGENT_ACCESS_OFF`. The app's `end_agent_session(.., AccessOff)` for both sessions afterwards adds nothing: two `ended` lines in all. A late **Allow** records nothing.
  - `in_a_test_world_the_apps_access_off_path_writes_the_one_ended_record`: on then off writes nothing by itself. The app's two calls deny the ask and write the one `ended`.

## Checks
- `cargo fmt --all --check`: clean.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: clean.
- `cargo xtask verify`: OK.
  - 3,444 passed, 0 failed, 162 ignored (3f: 3,439).
  - `commands-complete ok (152 commands)`: no new command.
  - `parity ok (278 OS branches in 34 files, 42 registry entries)`.
  - `unsafe ok`, `layers ok`, `purity ok`, `never-abort ok`.
- `scripts/ci-local.sh`: ok (`bans ok, licenses ok`, notices up to date).
- `cargo clippy --target x86_64-pc-windows-msvc -p emblem-engine -p emblem-domain -p emblem-primitives -p emblem-blueprint -p emblem-store -p emblem-web-wv2 --all-targets -- -D warnings`: clean. `emblem` can't cross-build here. Every new app item is used on both platforms: `AgentBoard::access`, `wiring::agent_access_now` and `agent_sessions_ended` from `settle`, and `AGENT_ACCESS_OFF` from `Router::stop`, as `AGENT_SESSION_STOPPED` is.

## Hand test (owner)
1. Build the bench bundle: `cargo xtask bench footprint --runs 1 --label accessoff`. Launch it: `open -n -a target/bench/Emblem.app --args --world accessoff`.
2. A one-command helper for the world's socket (a plain script connection, no session):
   `emset() { python3 -I -c 'import json,os,socket,sys; s=socket.socket(socket.AF_UNIX); s.connect(os.path.expanduser("~/Library/Application Support/Emblem (accessoff)/script.sock")); s.sendall((json.dumps({"id":1,"cmd":"settings.setForTest","params":{"key":"agent_access","value":sys.argv[1]=="on"}})+"\n").encode()); print(s.recv(65536).decode())' "$1"; }`
3. In terminal A: `python3 -I scripts/try-agent-approval.py accessoff --mode act`. Click **Allow for this session**. The toolbar shows the indicator, and the tab's banner shows after the snapshot.
4. In terminal B: `emset off` (it was off: off→off). Nothing changes: the indicator, the banner and terminal A's connection all stay.
5. `emset on`, then (optional) start a second `try-agent-approval.py accessoff` in terminal C and leave its sheet open.
6. `emset off`. At once:
   - the indicator and the banner go, and the sheet closes;
   - terminal A says Emblem closed the connection;
   - terminal C prints the denial "Agent access was turned off";
   - with the Settings window open, Settings › Agent access shows off. Settings › Agent activity shows "session ended: Agent access was turned off" once for session 1;
   - `grep -c agent-access-off "$HOME/Library/Application Support/Emblem (accessoff)/agent-activity.jsonl"` → `1`.
7. Optional, a waiting request: run step 3 again and approve. In terminal A, type `new` + Enter, then run `emset on; emset off`. If `tab.new` is still in flight, its answer is "Agent access was turned off". It usually answers first, which is fine.
8. The Settings toggle path is the same `settle` look (`Browser::ui` → `run` → `settle`) on the real profile. That needs real-profile sessions (3g).

## Still open
- Real-profile sessions end to end (3g). The engine half is tested here.
- Windows sessions (3h).
