# 2026-11-23: P3e integration step 2, checks, the live drive and the kept-actions cost

Branch `p3e` at 7a8208a (skeleton + streams A, B, C + the step-1 seam fixes). Plan:
`docs/emblem/2026-11-23-emblem-p3e-page-tools-plan.md` Task E. This step changed docs only
(`docs/emblem/search-menu-parity.md`, this file); no code, no test file, no gate. The three
read-only reviewers ran at the same time; their findings are ruled in the ledger, not here.

## Numbers

- Machine at start: 131 GiB free, load 1.2 to 3.1 (another project's jobs). `CARGO_BUILD_JOBS=3`,
  heavy commands through `/tmp/crm-heavy-lock.sh`.
- `cargo test --workspace --locked --no-fail-fast`: **2,739 passed / 0 failed / 133 ignored**
  (51 test binaries; before P3e 2,623 / 0 / 124: +116 passed, +9 ignored). `rank_perf` passed
  this time; nothing re-run.
- `scripts/ci-local.sh`: **ok**. fmt clean; clippy `--workspace --all-targets -D warnings` clean;
  `cargo xtask verify` OK, **commands-complete ok (112 commands)**; deny `bans ok, licenses ok`;
  `notices.sh --check` ok (demo-local skipped by the script, as always outside `EMBLEM_CI_UI=1`).
- Ignored lazy-menu timing test
  `menu_lists::tests::a_list_of_ten_thousand_pages_opens_fast` (10,000 history rows + 2,000
  bookmarks, bound 50 ms), load 2.2 to 2.6, debug build, `-- --ignored --exact`: **passed**; the
  time of the two lists, read by a temporary `eprintln!` of the test's own `took` (reverted with
  `git checkout`, three runs): **3.9 ms, 3.6 ms, 2.9 ms**. About 13 times under the bound, unoptimised.
- Kept-actions cost (plan decision 9), own `phys_footprint` read with `proc_pid_rusage` (the method
  `xtask/src/bench/measure.rs` uses), debug build, 5 tabs (3 with web views):
  - idle: 113.97, 113.95, 117.97 MB (samples 20 s apart; the 4 MB steps are an IOSurface coming and
    going, seen both before and after);
  - **200 bar rebuilds** by View > Hide Sidebar / Show Sidebar menu clicks (100 pairs, 24 s; each
    changes the item's words, so `MenuModel` changes and `set_menus` runs);
  - right after: 152.67 MB (the layout redraws), then after 20 / 40 / 60 s idle: **114.38, 118.38,
    114.38 MB**; `top` 0.0 % CPU, 15 threads, before and after.
  - Growth: **about 0.4 MB over 200 rebuilds, about 0.002 MB (2 KB) a rebuild**, inside the idle
    noise. Bounded by what the person clicks, as decision 9 assumed.
  - The brief said `raw window.toggleSidebar`; the socket refuses it (`surface-denied: …not
    available on the script surface`: it is UI only by design), so the menu was used instead.

## Driven live

Debug build (`cargo build -p emblem -p emblem-bench`), world `t3ei32272` only, my own loopback
server on 127.0.0.1:18411 (pages a, b, c; `/slow` answers after 30 s; `/drip` sends its head at
once and the rest after 25 s), `/tmp/emblem-p3e-ui.lock` checked (absent), held with the app's pid,
removed at the end. Menu clicks by System Events addressed to Emblem's pid; key codes only in an
`osascript` call that first makes Emblem frontmost and returns without sending if it is not; no
text typed. Screenshots by `screencapture -l` of Emblem's windows only, in `/tmp/t3ei-shots/`
(not committed).

- **The bar, flags off**, read through System Events and compared with `TODAYS_MENUS`
  (`apps/emblem/src/menu.rs`) by a diff: **identical** item for item in Search's order (Emblem,
  File, Edit, View, Tabs, Bookmarks, History, Window, Help); the only extra lines are AppKit's
  (AutoFill, Start Dictation, Emoji & Symbols, Enter Full Screen, the Window menu's Fill, Center,
  Move & Resize, Full Screen Tile, Remove Window from Set, the window list).
- **Flags on** (`settings.setForTest` `flags.tab_switching`, `flags.web_inspector`): the bar gained
  exactly View > separator, Web Inspector, JavaScript Console, Inspect Element (after Actual Size)
  and Tabs > Search Tabs… (after Previous Tab). **Off again: the bar equals the flags-off bar.**
- **⌘K** (key code 40 + ⌘): the field in "Search open tabs" with Page Gamma (chosen) and Page Beta,
  the selected tab left out (`1-cmdk.png`); Return switched to Gamma (probe: selected 4).
- **⌃Tab** (key code 48 + ⌃), flag on: back to the previously used tab (4 → 2). Flag off: next tab
  (2 → 1, wrapping).
- **View > Web Inspector** (flag on): opened **as a separate window** "Web Inspector — 127.0.0.1 —
  a" (`3-inspector-window.png`), not docked in the page card: the ledger's ruling 9a (docked) is out
  of date; A's later `detach_when_loaded` works in the real app. The same item again closed it (the
  window list back to Emblem's one window).
- **Notices**, all seen in the window's notice bar: File > Export as PDF… **"Saved Page
  Alpha.pdf"**, Save Page As… **"Saved Page Alpha.webarchive"** (files in `<world>/saved/`, 9,622
  bytes `%PDF-1.3` and 332 bytes `bplist00`), Tabs > Stop Sound in Tab **"Paused"**, Tabs > Copy as
  Markdown Link **"Link copied"** (log: `copy (test world, clipboard untouched): 39 bytes`). File >
  Share…: log `share (test world, no picker): an address of 25 bytes`, nothing on screen.
- **Stop** on `/slow1`: the toolbar showed ✕ while loading (`8-loading.png`); View > Stop Loading:
  `tab.wait` answered at once, the button back to reload (`9-stopped.png`).
- **Reload Page From Origin**: on the committed `/drip1` page it sent a new GET to the server
  (log 13:45:04) and the toolbar showed ✕ (`12-rfo-drip.png`); Stop Loading ended it at once
  (`13-…`). After a stopped (never committed) `/slow1` it reloaded the committed page `/a/`, which
  is right.
- **Rename, close, Recently Closed reopen**: two File > New Tab tabs navigated by the socket to a and
  b; `tab.rename {id 7, "Renamed Beta"}`; closed. History > Recently Visited read **Page Beta, Page
  Alpha**; Recently Closed read **Renamed Beta**; a click on it reopened tab 7, selected, and the
  sidebar row says **"Renamed Beta"** (`16-reopened.png`).
- **Show Bookmarks Bar**: clicked twice; the item read without, with, without the check (✓ follows
  the flag). **Hide/Show Sidebar**: View said "Hide Sidebar", after a click "Show Sidebar", after
  the next "Hide Sidebar".
- Note for the next driver: tabs made by `emblem-bench open` are bench tabs, which never enter the
  history or the reopen list (R4, `TabOrigin::Bench`), so the lazy lists say "Nothing yet" for
  them. Make the tabs with File > New Tab and navigate them by the socket.
- Not driven here (driven by the streams or covered by tests): Print sheet, Rename's Enter (needs
  typed text), ⇧⌘⌫, the ⌃-held panel, ⌥⌘I reaching a page with the flag off, the IP tile globe,
  rename across a relaunch.
- Cleaned: app quit by its menu, server stopped, the world folder and its WebKit store
  (`~/Library/WebKit/emblem/WebsiteDataStore/a6fadcc3-14f4-5de2-b1a7-fe565db52cd4`, created one
  second after the launch) removed file by file and by `rmdir`, lock removed.

## Defects found

None in the code. Not defects, recorded so nobody files them:
- `window.toggleSidebar` is UI only, so the kept-actions measurement cannot be scripted through the
  socket (by design, R9 surfaces).
- Ledger ruling 9a ("the inspector opens docked") no longer matches the app: it opens detached.

## Parity table

`docs/emblem/search-menu-parity.md` updated from the skeleton's, A's, B's and C's rows and the
step-1 seams: the new status word "added in P3e", the menu-order paragraph (Search's order now,
read from the running bar), File (Open Location… moved here, Share…, Save Page As…, Export as
PDF…, Print…), View (words for the sidebar and tabs position, Reload From Origin, a Stop Loading
row, the inspector behind its flag), Tabs (Back/Forward moved, ⌃Tab switcher and Search Tabs behind
`tab_switching`, Rename, Copy as Markdown Link, Stop Sound), Bookmarks (Show Bookmarks Bar check,
All Bookmarks), History (the two lazy lists, Downloads moved, Clear History… ⇧⌘⌫ history only),
`settings.set` no longer only in Settings, the dynamic-state section, "Not done on purpose" and
"Next tasks". Passwords stays **needs P4**.

## Draft close-out (for the controller, after the fix streams and the bench)

**What landed.** 112 commands (103 + 9). Page tools: Print ⌘P (sheet), Export as PDF…, Save Page
As… (web archive), Share…, Reload Page From Origin ⌥⌘R, Stop Loading ⌘. and the toolbar Stop, Stop
Sound in Tab ⇧⌘M, Copy as Markdown Link, Rename Tab…; Web Inspector / Console / Inspect Element
behind `web_inspector` (private WebKit API, detached window, never `isInspectable`, refused for
private tabs); Search Tabs ⌘K and the ⌃Tab recent-tab switcher behind `tab_switching`; menu words
and checks that follow the state; Recently Visited, Recently Closed and All Bookmarks as lazy
native submenus; Clear History… ⇧⌘⌫ that always asks (Cancel by default); Search's menu order; the
IP/localhost tile globe.

**Numbers.** Tests 2,739 passed / 0 failed / 133 ignored; ci-local ok (112 commands); web-wk live
suite 124 passed / 662 checks (step 1); lazy-menu open with 10,000 history rows and 2,000
bookmarks 2.9 to 3.9 ms (debug, bound 50 ms); 200 bar rebuilds cost about 0.4 MB (0.002 MB each).
To fill after the fixes: cold start, idle CPU, own footprint, bundle size (`cargo xtask bench
daily`, P6: 385 ms, 0.071 %, 75/90 MB, 16.6 MB of 20), and the 60 s idle check (no thread, timer
or monitor left after a lazy menu, a switch and the inspector).

**Still open.** Mute Tab and a page's own `window.print()` (SPI); Clear Browsing Data for cookies,
sign-ins and cache; Edit Bookmark…; greying Reopen/Back/Forward by state; favicons in the lazy
menus and grouped closes; land-on-release for ⌘K; Rename ends only on Enter (Search commits on a
click elsewhere, ruling 6d); the lazy-menu provider's borrow failure falls back through a caught
panic (C's decision 6); leftover per-world WebKit stores from test worlds (the bench-cleaner
item); the reviewers' findings and their fixes.

**Owner items.** Turn on `tab_switching` and `web_inspector` to try them (both default off); the
inspector uses private WebKit API (fine outside the App Store, may stop working in a macOS update,
then says "not available"); decide whether Rename should commit on a click elsewhere as Search
does; merge `p3e` into `main` (local).
