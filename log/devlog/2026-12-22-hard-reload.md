# 2026-12-22: hard reload is easy to find (owner's request)

The owner, building a site in Emblem: after editing a page, Ctrl+R showed the old version, and only a private tab showed the new one. Emblem has had **Reload Page From Origin** since P3e (⌥⌘R on the Mac, Ctrl+F5 / Ctrl+Alt+R on Windows), but not on the keys a developer reaches for.

**Measured first** (test world, local server whose `app.js` has `max-age=31536000`):
- After the server moved to v2, `tab.reload` kept the cached script (title stayed `v1`). That is the owner's report.
- `tab.reload {fromOrigin: true}` refetched the page and `app.js` with `Cache-Control: no-cache` (title `v2`).

So WebKit's `reloadFromOrigin` does what's needed. WebView2 already uses CDP `Page.reload {ignoreCache: true}` (B-02).

## What landed
- **Windows: Ctrl+Shift+R** is a hard reload (`keymap::PC_HARD_RELOAD`), as in Chrome, Edge and Firefox. `Keymap::for_pc` adds it to a keymap that has a hard reload (⌥⌘R).
- **Windows: the reader moves from Ctrl+Shift+R to F9**, Edge's Immersive Reader key. `win_accel` now hands bare F9 over from the page, as it does F5.
- **Both platforms:** a Shift- or Option/Alt-click on the reload button reloads past the caches (`toolbar::click_params`), like Chrome's Shift-click. Both reload buttons use it (`toolbar.rs`, `window.rs::nav_button`).
- **The Mac's keys are unchanged.** ⇧⌘R is the reader (Safari's key) and ⌥⌘R is the hard reload (Safari's "Reload Page From Origin", in the View menu).

`[decided-by-agent]`:
- **Windows reader on F9:** two keys can't share Ctrl+Shift+R, and developers expect the hard reload there.
- **The Mac keeps Safari's keys:** Emblem's Mac keymap follows Safari throughout.
- **No new App Menu row on Windows:** the keys and the Shift-click cover it.

Tests:
- `the_pc_hard_reload_is_ctrl_shift_r_and_the_reader_moves_to_f9`
- `ctrl_shift_r_reloads_past_the_caches_and_f9_is_the_reader`, through `match_key` with Windows virtual keys
- `a_shift_or_option_click_on_reload_reloads_past_the_caches`
- the PC binding count, updated

## Still open
- On Windows, live check by the owner: Ctrl+Shift+R and Shift-click on a page whose script is cached, and F9 for the reader.
- A plain reload still keeps subresources with a long `max-age`. Chrome does the same since 2017; the hard reload is the way past it.
