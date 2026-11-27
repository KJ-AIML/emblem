# Emblem: the Peel icon and the Welcome page (design)

Status: **Approved** by the owner on 2026-11-27 (the design, the gate change to `xtask/src/icon.rs` and `assets/Emblem.icns`, and the finished screens and style guide in `docs/emblem/design/peel/`: "wow love it"). Plan: `docs/plans/2026-11-27-emblem-peel-icon-welcome-plan.md`. Date: 2026-11-27. Size: a project (an icon, a new mark in the app, a first-run page, two settings it acts on).
Reference files (a prototype, not product code): `docs/emblem/design/peel/` (`icon.svg`, `mark.svg`, `mark-mono.svg`, `onboarding.html`).

## Intent and why
Emblem's icon today (a charcoal tile, an off-white ring, a diamond) says nothing, and a new person meets no first-run screen at all. The owner wants a fun, memorable icon in the family of Arc, Zen and Dia, and a first screen that introduces it. Two rounds of independent designs (21 concepts) ended with the owner choosing **"Peel"**: a round cream sticker on a cobalt tile, one edge peeled up to show its pale-blue back. The idea: a badge you press onto your Mac (the name "Emblem"), and a lifted corner that says "you can look underneath" (open source).

Friend test: "a blue square with a round cream sticker on it, and the bottom-right edge is peeling up."

## Goals
1. A new app icon (Dock, Finder, About) that is recognisable at 16 px and 32 px and in the Dock beside others.
2. The same mark inside the app: the new-tab page (replaces `apps/emblem/assets/newtab-mark.png`), the Welcome page, and later the About box. A one-colour mark for menus and for the Windows tray and Linux later.
3. A **Welcome page** (`emblem://welcome`, issue #4): three short screens, shown once on first run, and reachable from Emblem > Welcome…. It sets two real things: tab position (sidebar or top) and an accent colour, and offers bookmark import. It costs nothing at idle.

## Non-goals
- No mascot. The jellyfish "Em" (concept 01) is not used; Peel is the only character of the brand.
- No change to how Spaces or accents work. The page uses the existing commands (`settings.set`, `space.setAccent`, `bookmark.import`, `page.open`); no new command.
- No "make Emblem the default browser" in 0.1.0 (see Calls). No Windows or Linux icon files yet.
- No sound, no network, no account, no analytics.

## Anti-goals (a failure even if it works)
- Anything that keeps running when nothing happens: an infinite animation, a timer, a web view for the page.
- A look that reads as Dia (a lone round shape on a soft field): the peel is what separates it, so it must stay crisp at every size.
- Copy with invented numbers or marketing words. Only the facts already published in `README.md`.

## Constraints (from the repo)
- **Gate file.** `cargo xtask icon` (`xtask/src/icon.rs`) draws the current icon and `assets/Emblem.icns` is its committed output; `cargo xtask bundle` only copies it. `xtask/**` is a gate path (AGENTS.md): **changing the icon generator needs the owner's explicit OK**, as W0-G did.
- **Idle cost.** The Welcome page is a GPUI internal page, like Settings or History: no web view at idle (issue #4 acceptance). Animation plays once when a screen appears and then stops. If the OS says "reduce motion", it does not play.
- **R6.** Spaces are off by default (`flags.spaces`); with them off the accent is the neutral 0. The Welcome page must not turn a feature on without saying so.
- **R9.** A debug or `--world` run must never write to the real profile; the first-run marker lives in the profile of the world that ran.
- **Accents.** The app's accent palette is the eight in `ui/theme.rs` (`SWATCHES`: Slate, Maroon, Orange, Olive, Green, Teal, Blue, Violet). The page offers these, not the five of the prototype.
- **GPUI can draw** rounded rects, circles, paths (arcs and quadratic curves), solid and linear-gradient fills, opacity and rotation. The page and the in-app mark use only these.
- The new-tab page draws its mark from a PNG (`include_bytes!`); the Welcome page may do the same or draw paths.

## Approaches considered
**Which design.** 21 concepts: 10 in round one (wax seals, mobile, blink, ember, blazon), 11 in round two (creature, sticker, tab stack, drop, door, acorn, blocks, pixel frog, kite, LED panel). The owner shortlisted **01 Em** and **06 Peel** and chose **Peel**. Options considered after that: Em only, Peel only, Peel as icon with Em as an in-app mascot. *Peel only* was chosen: it reads best at 16 and 32 px (Em's arms blur into a fringe and the dome can read as a mushroom) and it has one character to maintain.

**How the icon is produced** (needs the owner's OK either way).
- **A. Port Peel into `xtask/src/icon.rs`** and keep the module's rule: each size drawn on its own from shapes (a signed-distance circle clipped by a chord, a flap bounded by a quadratic curve, two gradients, a soft shadow), no scaling of a big picture. Crisp at 16 and 32 px, reproducible, no new dependency. More code (a few hundred lines).
- **B. Commit PNGs rendered from `icon.svg`** and let `xtask icon` only pack them with `iconutil`. Fast, but the small sizes are a downscale (the peel edge goes soft at 16 px) and the design is no longer rebuilt from code.
**Chosen: A** [decided-by-agent]. B is the fallback if A takes too long at 16 px.

**How the page is built.** *GPUI internal page* (chosen: issue #4, no web view, same family as Settings) against *an HTML page in a web view* (rejected: costs a web view and a content process).

## The design

### The mark
- Geometry (from `docs/emblem/design/peel/`): the tile is Apple's 824 px rounded square (100 px margin, radius 185). The sticker is a circle of radius 305 centred a little right and below the middle, cut by a chord, turned 45 degrees so the cut runs from upper right to lower left. The flap is the region between the chord and a quadratic curve that bows toward the sticker's middle.
- Colours: tile cobalt `#2647D8` (gradient `#3D64F5` top-left to `#1A2E9E` bottom-right), paper `#F6EEDD` (gradient `#FFF8EA` to `#EBDDC2`), flap `#5B82FF` to `#C8D7FF`. These are the starting values; the builder tunes them against the 16 px render.
- **Three artworks.** (1) the icon with its tile (soft shadow under the sticker and a lighter glow on the tile may use blur in the rendered picture only); (2) the in-app **mark** with no tile: two paths, two linear gradients, one rotation, no blur; (3) the **mono mark** (`currentColor`) for 16 px menus.
- **A variant for dark surfaces.** The cobalt sticker on a dark sidebar is low in contrast. The mark on a dark ground is drawn with the paper colour as the sticker and cobalt kept for the flap. The builder draws it and checks contrast against `theme.rs`'s dark chrome.

### The Welcome page
Three screens, a Skip link on each, Back and Next, keyboard (Left, Right, Enter, Esc = skip), and a clear "Start browsing" on the last. The prototype `onboarding.html` is the visual and copy draft (960 x 640 points).
1. **Hello. This is Emblem.** The sticker drops onto the cobalt field and its edge peels up once (about 1.5 s), then stops. Two lines of copy; no more.
2. **Make it yours.** *Tabs:* **Down the side** or **Along the top** (`settings.set tabs_position` = `left` or `top`). *Spaces:* a switch, **off**, with one plain line: "Spaces keep groups of tabs apart, each with its own colour. This also turns on profiles." Turning it on (`settings.set flags.spaces = true`) shows the eight accent swatches and the choice is applied with `space.setAccent` on the first space; with the switch off there are no swatches and the mock window stays neutral (Slate). A live mock window changes as you choose. [decided-by-agent, R6: the flag `spaces` also gates profiles, so the copy says both; Spaces are never turned on silently.]
3. **Light on your Mac, quiet about you.** Four short facts, each with a peel corner: about 18 MB; tabs that sleep (the front tab and a few recent ones live, 50 restored tabs load one); ads and trackers blocked before they load; private tabs write nothing to disk. One optional step: **Bring your bookmarks** (the page opens a file picker and passes the HTML text to `bookmark.import {html}`; the Bookmarks page already has this picker and the page reuses it). Then "Start browsing".
Copy is English, plain and short. Numbers come only from the measurements in `README.md` ("about 18 MB" for the app bundle, "about 75 to 90 MB" of its own memory, "about 0.05 to 0.07 % of one core" idle). No other numbers.

### When it opens
- **First run = a new profile only.** The page opens in the first window of a profile that has no `welcome_shown` marker **and** no stored data yet (no session, history or bookmarks). A profile that already has data is treated as having seen it, so people who upgrade are never shown it. The marker is set when the page **opens** (not when it ends), so a crash cannot loop it. A new setting `welcome_shown` (default false) in the settings schema is the simplest place (it goes in `NOT_ON_THE_PAGE` of the Settings page test); the builder may choose another if the store layout prefers it. It opens in a normal tab, never a private one. [decided-by-agent]
- **Always:** Emblem > Welcome… opens it (`page.open {page: "welcome"}`), with a test in the menu snapshot (issue #4).
- Skip and the last button both close the page into the normal new-tab page.

## Calls made without asking [decided-by-agent]
1. Peel is the only brand character; Em is dropped.
2. Icon pipeline A (port into `xtask icon`), B as fallback.
3. Welcome is a GPUI internal page, not a web view.
4. Spaces is an explicit switch on screen 2 (off by default); colours show only when it is on, and the copy says it also turns on profiles.
5. "Make Emblem the default browser" is **left out of 0.1.0**: there is no command for it and it needs new unsafe code in `emblem-sys-mac` and URL scheme entries in `Info.plist`. It becomes a separate issue.
6. The first-run marker is set when the page opens.
7. Reduced motion means no animation (the page appears settled).
8. People who already have a profile never see the Welcome page automatically (a new profile only); Emblem > Welcome… still opens it.
9. **Scope and order.** In scope without a gate: a new `InternalPage::Welcome` in `emblem-domain` and its `page.open` parsing, the settings key, the Welcome view, the new in-app mark. **Work in two tasks:** (T1) mark artwork, Welcome page and first-run rule (no gate file touched); (T2) the icon port into `xtask icon`, which starts only after the owner's OK on the gate and rewrites the tests `committed_icns_is_what_the_generator_makes` and `the_icon_is_a_rounded_square_with_a_mark…`. The controller decides "A took too long, use B": if the 16 and 32 px renders are not acceptable after two review rounds, switch to B.
11. **When choices apply.** The choices on screen 2 are applied when the person presses Next on that screen or Start browsing; Skip and Esc apply nothing. Turning Spaces on pre-selects Blue.
10. **Which mark where.** On light surfaces (new-tab page, Welcome light) the in-app mark is `mark.svg` as drawn: a **cobalt sticker with a light flap**. On dark surfaces it is the variant described above (cream sticker, cobalt flap). The icon with its tile is the cream sticker on cobalt. `newtab-mark.png` is replaced by the mark that matches the page's appearance (light or dark).

## What is left to the builder
- Port the three artworks to Rust (icon in `xtask`, mark as two paths in the app, mono mark) and compare against the reference SVG at 1024, 256, 64, 32 and 16 px.
- The dark-surface mark variant and its contrast check.
- The `PageModel` for Welcome: plain data over `BrowserState`, every rule a unit test (as `newtab.rs` does), the view over it.
- How GPUI reads "reduce motion" and how to stop the animation cleanly.
- Windows `.ico` and the tray mono mark come with the Windows steps (P7), from the same geometry.

## Verification
- A unit test that each icon size renders and that the 16 px and 32 px renders have the peel edge in the right place (key pixels), plus a golden checksum of `Emblem.iconset` so a drift is seen.
- Welcome `PageModel` tests (first run opens it in a normal tab, never a private one; the marker is set once, Skip and Start both leave a normal new tab, accent Slate leaves Spaces off, any other turns them on).
- The menu snapshot test of issue #4.
- `cargo fmt`, `cargo clippy -D warnings`, `cargo xtask verify`, a run of the bundle and a look at the Dock icon at 16 and 32 px by the owner.
- An idle-CPU check: with the Welcome page open and settled, the process stays at the idle figure.

## Owner decisions needed
1. **Approve this design.**
2. **OK to change the gate file `xtask/src/icon.rs`** (and, if the icon assets change, `assets/Emblem.icns`).
3. Veto any of the calls above (most likely: 4 and 5).
