# 2026-12-23: the approval bar names the program on Windows (MCP 3h step 2, #136)

Branch `win/136-peer-identity`, on top of `win/136-script-pipe`. Windows agent.

## What landed
- `emblem_sys_win::peer`: the pipe client's pid, its executable's path, and that file's Authenticode
  signature with the name on the certificate. `Signed`, `Unsigned`, `Invalid`, `Unknown`, as on the Mac.
- `platform::peer_label` has a Windows body in the Mac's words, so the bar's wording is untouched.
- A file with no signature of its own is looked up in the system's catalogs. Without that,
  `cmd.exe` and PowerShell would be called unsigned.
- No network (R2): no revocation list is fetched, only cached ones are read.

## Mac
No Mac code changed. macOS checks the signature of the running code; Windows has no such thing, so
this checks the file on disk, held open against changes while it is read.

## Numbers
- One check per connection, on the accept thread as on the Mac: `emblem-mcp.exe` 7 ms, `python.exe` 6,
  `git.exe` 35, PowerShell 20 (catalog), `node.exe` 158 (debug build, one run each).
- By hand, test world `qa136`, `emblem-mcp --mode act`: the bar says "pid 35956,
  ...\emblem-mcp.exe  Unsigned binary".

## [decided-by-agent]
- A certificate whose trust fails for any reason (changed file, untrusted root, expired without a
  timestamp) is "Invalid signature"; only a file that cannot be read is "Unknown".

## Still open
- 3h steps 3 to 5.
- `emblem-mcp.exe` itself is unsigned, so the bar always warns about it, as it does for a Mac build
  that is not signed. Signing the Windows builds is the owner's.
