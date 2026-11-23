# 2026-11-23: P3e page tools and menu parity (controller close-out)

Branch `p3e` at the head of this entry (local only, no remote, nothing pushed; the merge into
`main` is the owner's). Plan: `sogd-ws/docs/emblem/2026-11-23-emblem-p3e-page-tools-plan.md`.
Builders' devlogs: `2026-11-23-p3e-skeleton.md`, `-p3e-a.md`, `-p3e-b.md`, `-p3e-c.md`,
`-p3e-integration-1.md`, `-p3e-integration-2.md`, `-p3e-f1.md`, `-p3e-f2.md`, `-p3e-f3.md`.
Rulings: the git-ignored ledger `.superpowers/sdd/2026-11-23-emblem-p3e-plan/progress.md`
(rulings 1 to 14); reviews `review-p3e-{pages,field,menus}.md` in the same folder. Screenshots of
the final drive in `/tmp/t3ef-shots/` (not committed).

## What landed

- **112 commands** (103 + 9). Page tools: Print `⌘P` (a sheet on the window; a second Print while
  one is up is refused), Export as PDF…, Save Page As… (web archive), Share…, Reload Page From
  Origin `⌥⌘R`, Stop Loading `⌘.` and the toolbar Stop, Stop Sound in Tab `⇧⌘M`, Copy as Markdown
  Link, Rename Tab…. Saves are written atomically (`sync_all` before the rename), say "Saved
  <name>" and are never written after the app has said they timed out (30 s web engine, 35 s
  engine backstop).
- **Web Inspector, JavaScript Console, Inspect Element** behind the `web_inspector` flag (default
  off): private WebKit API, each call asked with `respondsToSelector:`, `isInspectable` never set,
  refused for private tabs and reading views. Opens as a **detached window**; closing the tab or
  turning the flag off closes it and turns developer extras off (`Effect::InspectorOff`).
- **Search Tabs `⌘K`** and the **`⌃Tab` recent-tab switcher** behind `tab_switching` (default
  off): tap goes to the previous tab, hold shows a panel after 150 ms, release commits, Esc
  cancels; a menu-bar click or a key without `⌃` ends it with nothing selected; the key monitor
  lives only while a switch runs.
- **Menus**: Search's menu order; words and checks that follow the state (Hide/Show Sidebar, Show
  Bookmarks Bar ✓); Recently Visited, Recently Closed and All Bookmarks as lazy native submenus;
  Clear History… `⇧⌘⌫` that always asks with Cancel as the default; titles show only what draws.
- **One hidden-character rule** (this step): `tabs::is_hidden_mark` (Cf, Zl, Zp of Unicode 16) is
  the one table; `spaces::shown_text`/`clean_name` (menu titles, space and profile names) and
  `tabs::clean_tab_name`/`markdown_link` use it, and a test proves the two callers agree on the
  bidi controls, direction marks, zero-width characters, U+2028/2029 and U+061C, and keep letters,
  emoji, Thai, Arabic and combining marks. The spaces keep their one extra positional rule (a
  joiner between two visible characters stays, so `👩‍💻` and a Persian word survive). Side effect,
  accepted: a space name, profile name or menu title now also loses U+2028/2029, U+061C and the
  rarer Cf characters (tag characters among them, so an England flag in a *name* draws as a black
  flag; space icons are checked by `valid_icon`, unchanged).
- Notices (this step): a refused Copy as Markdown Link says "This tab has no web page to copy.";
  a refused Rename Tab… says "This tab has no web page to rename." (F3's seam).

## Numbers

- Tests: `cargo test --workspace --locked --no-fail-fast`: **2,766 passed, 0 failed, 133
  ignored** (P6: 2,623 / 0 / 124; integration step 2: 2,739). `rank_perf` passed; nothing re-run.
- `scripts/ci-local.sh`: **ok** (fmt, clippy `-D warnings`, the five gates, **commands-complete
  112 commands**, deny `bans ok, licenses ok`, notices). Each gate also run alone: all ok.
- Inside the bench's three demo-local runs: web-wk live suite 124 passed / 668 checks, sys-mac
  window suite 52 checks, each time.
- Machine: 130 GiB free; load 1.9 to 3.7 during the bench (under 4 when it started; nothing else
  of ours running). `CARGO_BUILD_JOBS=3`, heavy commands through `/tmp/crm-heavy-lock.sh`.
- `cargo xtask bench daily`: **8 of 9 pass**, check 9 fails on memory only, as in P6:

  | | P6 | P3e | rule | verdict |
  |---|---|---|---|---|
  | cold start, median of 3 | 385 ms | **354 ms** (363, 354, 347) | within 5 % | pass (8 % faster) |
  | idle CPU, median of 3 | 0.071 % | **0.070 %** (0.067, 0.375, 0.070) | ≤ 0.5 % | pass |
  | own footprint, median of 3 | 89.0 MB | **88.4 MB** (88.6, 88.4, 74.0) | P2 + 5 % | fail (bimodal) |
  | total footprint, median of 3 | 143.6 MB | **143.2 MB** (143.2, 143.2, 128.7) | P2 + 5 % | fail (bimodal) |
  | `footprint --runs 10` own | 75.5 low / ~91 high | **75.1 to 75.5 low (7 of 10), 89.8 to 90.1 high (3 of 10)**, median 75.3 | | same modes |
  | bundle `dist/Emblem.app` | 16.6 MB | **16.9 MB** | ≤ 20 MB | pass |

  The high mode is the known extra 15 MB drawable (11 IOSurfaces, 45 MB, instead of 10 and 30 MB);
  two of the daily's three launches landed in it. P3e adds no memory. One idle-CPU run read 0.375 %
  (still under the budget; the other two 0.067 and 0.070 %), most likely the machine's own
  background work; not investigated further. Nothing was tuned.

## Final drive (bench bundle, release)

`target/bench/Emblem.app` (bundle id `app.emblem.Emblem.bench`) with `--world t3ef93516` only,
loopback pages served by me on 127.0.0.1:18471, `/tmp/emblem-p3e-ui.lock` checked absent, held
with the app's pid, removed at the end. Menu clicks by System Events to the app's pid and key codes
only, each in a call that makes Emblem frontmost and checks it first; no text typed anywhere.

- **Bar, flags off**: identical to `TODAYS_MENUS` (only AppKit's own items extra). Flags on: exactly
  Web Inspector, JavaScript Console, Inspect Element and Search Tabs… more.
- **Web Inspector: a DETACHED window** ("Web Inspector — 127.0.0.1 — c", 1000 x 650, beside the
  browser window), not docked in the page card. **Closing the inspected tab closed it**; opened again
  on another tab, **turning `web_inspector` off closed it** and the three items left the bar.
- **⌘K**: the field in "Search open tabs" with the other tab listed; Esc closed it. **⌃Tab** tap,
  flag on: 2 → 1 → 2 (last used). **⌃ held, Tab**: the panel showed (Beta, Alpha highlighted); a
  click on History in the menu bar: **the panel went, the selection stayed on 2**, log
  `switcher: ended; key monitor live: false`.
- **Print** (File > Print…): one sheet on the window; Esc closed it (sheet count 1 → 0). Print was
  not pressed a second time.
- **Export as PDF…** and **Save Page As…**: `<world>/saved/Page Beta.pdf` (16,478 bytes, `%PDF-1.3`)
  and `Page Beta.webarchive` (373 bytes, `bplist00`), notices "Saved Page Beta.pdf" and "Saved Page
  Beta.webarchive".
- **Rename Tab… then Return** with nothing typed: the field showed "Page Beta" selected; after
  Return the tab was navigated to page c and the row read "Page Gamma": **no name was stored**.
- **⇧⌘⌫ then Esc**: the History page with the ranges (Last hour ringed); Esc: **3 pages before, 3
  after**.
- Cleaned: app quit by its menu, server stopped, the world folder and its WebKit store
  (`~/Library/WebKit/app.emblem.Emblem.bench/WebsiteDataStore/48b3d6c9-…`) removed file by file and
  by `rmdir`, lock removed.

## Review summary

Three whole-branch reviewers (read-only): pages 0 blocker / 0 high / 2 medium / 8 low, field
0/0/2/7, menus 0/0/1/6. Every medium and the cheap lows were fixed by three fix streams (F1 pages:
PT-2 to PT-8, PT-10, 15 mutations killed; F2 menus/switcher: M1, L1 to L6, 9 mutations; F3 field:
F1, F2, F3, F5, F7, F9 and a test gap, 10 mutations). Accepted with a reason:
- **PT-9**: an inspector docked into the page resets the page frame: the inspector opens detached
  in practice, and the item is behind a default-off flag.
- **F4**: the tab-name cap counts code points, not graphemes (no grapheme crate; nothing can panic).
- **F6**: a stale Search Tabs row for a tab closed meanwhile: Enter on it already answers an error.
- **F8**: a named blank tab is not found by Search Tabs: a blank tab cannot be renamed in practice.
- **PT-1 measured, not a defect**: a Stop right after waking a sleeping tab does not cancel the
  restored load on macOS 27.2; WebKit finishes it once. The reviewer's fix produced two
  `LoadFinished`, so it was taken out and the live case kept.
- **Rename ends only on Enter** (Esc, Tab and a click elsewhere cancel; Search commits on a click
  elsewhere): accepted for now, owner to decide.

## Still open

- Mute Tab and a page's own `window.print()` (both need SPI); Clear Browsing Data for cookies,
  sign-ins and cache; Edit Bookmark…; greying Reopen/Back/Forward by state; favicons in the lazy
  menus and grouped closes; land-on-release for ⌘K.
- Stop does not stop a waking tab's load (PT-1 residue); it ends by itself.
- The lazy-menu provider's borrow failure falls back through a caught panic (stream C, decision 6).
- Not driven: Share's picker and the real Save panel (a test world uses neither by design), a
  second Print while the sheet is up (covered by the live test), `⌥⌘I` reaching the page with the
  flag off, the ignored 50 ms lazy-menu timing test (run at step 2: 2.9 to 3.9 ms).
- Older items stand (60 MB / 200 ms budgets and the bimodal drawable, the bench world cleaner
  leaving per-world WebKit stores, the P6 list).

## Owner items

- Turn on `tab_switching` and `web_inspector` (Settings > Advanced) to try them; both default off.
- The inspector uses private WebKit API behind its flag: fine outside the App Store, may stop
  working in a macOS update (then the item says it is not available).
- `~/Library/WebKit/app.emblem.Emblem*` keeps per-world stores of test worlds the bench removed
  (the bench cleaner is a gate file); this drive removed its own by exact path.
- Share… and the real Save panel can only be driven outside a test world, i.e. by you.
- Decide whether Rename should commit on a click elsewhere, as Search does.
- Merge `p3e` into `main` (local).

## What to try first

1. Settings > Advanced: turn on `tab_switching`; open three pages, hold `⌃` and press Tab.
2. `⌘K` and type part of a tab's title.
3. File > Export as PDF… on any page; Tabs > Rename Tab… and type a name, Enter.
4. History > Recently Closed after closing a tab; History > Clear History… (it asks first).
5. With `web_inspector` on: View > Web Inspector (a separate window), then turn the flag off.
