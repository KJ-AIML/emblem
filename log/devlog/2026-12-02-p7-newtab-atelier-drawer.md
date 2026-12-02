# 2026-12-02 — New Tab Atelier Drawer customization (canvas, wallpapers, pinned & hidden shortcuts)

Branch: `win/newtab-atelier-drawer` (from `origin/main` `1d92873`).
Approved by owner after reviewing 5 interactive New Tab customization proposals (`Concept 01: Atelier Drawer`).

## What landed
- **`emblem-blueprint` (`crates/emblem-blueprint/src/{newtab.rs,settings.rs,lib.rs}`):**
  - Added `NewTabSettings`, `NewTabCanvas` (`tint`, `bloom`, `dots`, `grid`, `wallpaper`), `WallpaperPreset` (`kyoto`, `nordic`, `horizon`, `paper`), `TileSource` (`all`, `pinned`, `off`), and `NewTabShortcut` under `Settings::new_tab`.
  - Tolerant `Deserialize` matching `Settings` and `Flags` (missing/unknown/wrong-type subfields fall back individually without losing other settings); strict `sanitized()` bounds (`scrim` clamped `0..=75`, `pinned_shortcuts` capped at `24` with `http`/`https` validation and credential stripping, `hidden_hosts` capped at `200` and normalised, `wallpaper_file` restricted to a single safe ASCII raster filename with no path traversal).
  - Defaults preserve Emblem's exact classic New Tab look (`NewTabCanvas::Tint`, `TileSource::All`, `show_titles: true`, `compact_tiles: false`).
  - Added `"new_tab"` to `NOT_ON_THE_PAGE` in `settings.rs` (customised directly via the Atelier Drawer, like `sidebar_width`).
- **`emblem-engine` (`crates/emblem-engine/src/cmds/window.rs`, `crates/emblem-engine/tests/cmds.rs`, `apps/emblem/src/menu.rs`):**
  - Added UI-only `window.setNewTab { settings }` command (`Surfaces::UI`, `Kind::Action`) that sanitises input, emits `Event::SettingsChanged` only on real changes (no-op writes nothing), and returns the sanitised `NewTabSettings`.
  - Registered in `cmds::window::all()`, `tests/cmds.rs::EXPECTED` (129 commands total), and `apps/emblem/src/menu.rs::NOT_IN_THE_MENUS`.
- **Pure GPUI canvas & local wallpaper storage (`apps/emblem/src/ui/pages/newtab_canvas.rs`, `apps/emblem/src/{wiring.rs,app.rs}`):**
  - Exposed `AppHost::world_dir()` / `Browser::world_dir()` so local wallpapers live strictly inside `<world_dir>/wallpapers/` (world-isolated under R9, zero network under R2).
  - Implemented `import_wallpaper` / `load_wallpaper` / `remove_wallpapers`: bounded read (`16 MiB` cap via `File::take`), PNG/JPEG/WebP magic-byte verification, atomic write + rename, automatic cleanup of superseded managed wallpaper files, and per-filename caching in `NewTabPage`.
  - Implemented pure GPUI backdrops (`Space Tint`, `Soft Bloom`, `Studio Dots` dot matrix, `Blueprint Grid` hairline grid, and 4 local procedural `Wallpaper` presets + custom local photo with adjustable Contrast Scrim) and `effective_dark_surface` so ink and the Peel mark remain readable on dark wallpapers in light mode.
- **Atelier Drawer & tile management (`apps/emblem/src/ui/pages/newtab.rs`):**
  - Added quiet bottom-right `Customize` / `Done` pill opening the `312 pt` right-hand `Customize New Tab` drawer (hidden on private tabs for strict R4 isolation).
  - Inside the drawer: live miniature preview cards for all 5 canvas styles, 4 wallpaper presets, cross-platform `Upload Wallpaper from PC…` via GPUI `cx.prompt_for_paths` + background import, Contrast Scrim step bar (`0%..75%`) & `±5%` steppers, 8-swatch `Space Colour` picker wired to `space.setAccent` (gated on `flags.spaces` / R6), `Auto + Pins` / `Pinned Only` / `Hide` segmented control, `Show site labels` and `Compact 5-column grid` switches, `Restore all` for dismissed sites, inline `+ Add Bookmark / Shortcut…` form with URL validation and focus hygiene, and `Reset New Tab defaults`.
  - Added `merged_tiles` (pinned shortcuts first, auto-history top sites backfilled skipping `hidden_hosts` and already-pinned hosts, up to 8 classic or 10 compact tiles), per-tile hover `★`/`☆` Pin/Unpin and `×` Remove buttons, trailing `+ Add shortcut` tile, and bottom-left `Removed <site> · Undo` pill.
  - Preserved all R1/R2/R4/R5/R6/R9 guarantees and all source-level tests (`every_listener_of_the_page_is_guarded`, `a_tile_opens_on_a_click_not_on_a_mouse_up`, `the_search_card_is_a_neutral_grey_...`, `the_current_spaces_accent_is_read_in_one_place`).

## `[decided-by-agent]` calls
- **Store New Tab preferences under `Settings::new_tab` written via UI-only `window.setNewTab`:** follows the exact `sidebar_width` / `window.setSidebarWidth` architecture, reusing world-scoped `emblem.redb` persistence, debounced atomic writes, read-only guards, and tolerant deserialization without adding a new store table or cluttering `emblem://settings`.
- **Use GPUI `cx.prompt_for_paths` for wallpaper selection:** works natively on both macOS and Windows with zero OS-specific FFI, even before W4 wires `emblem-sys-win::panels`.
- **Keep private blank tabs strictly clean (R4):** private blank tabs never read history, show zero tiles, hide the Atelier customization drawer/pill, and keep the plain flat space card.
- **Removing a pinned tile also hides its host when no other pin shares that host:** prevents a dismissed pinned site from immediately snapping back as an auto-history tile, while `Undo` cleanly reverses both changes.

## Verification
- Full Windows CI gate (`powershell -ExecutionPolicy Bypass -File scripts\ci-local.ps1`): **`ci-local: ok`** — `cargo fmt --all --check` ok, `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings` ok, `cargo xtask verify` ok (`layers ok`, `never-abort ok`, `purity ok`, `unsafe ok`, `tests ok`: **2,754 passed, 0 failed, 20 ignored** across 53 suites, `commands-complete ok (129 commands)`, `verify: OK`), `cargo deny check licenses bans` ok (`bans ok, licenses ok`).
- Live Windows smoke launch (`target\debug\emblem.exe --world atelier-smoke`, R9 isolated): launched cleanly (`1 tabs, 0 with a web view`), stayed alive 3 s with zero panics/errors, closed cleanly via `WM_CLOSE`.

## Still open
- Mac verification of shared files (`crates/emblem-blueprint/src/{lib.rs,newtab.rs,settings.rs}`, `crates/emblem-engine/src/cmds/window.rs`, `crates/emblem-engine/tests/cmds.rs`, `apps/emblem/src/{app.rs,menu.rs,wiring.rs}`, `apps/emblem/src/ui/pages/{mod.rs,newtab.rs,newtab_canvas.rs}`) under `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo xtask verify`.
- Owner interactive dogfooding of Atelier Drawer (canvas styles, local photo wallpaper upload + scrim, Space Colour sync, tile pin/remove/undo, custom shortcuts) on Windows 11.
