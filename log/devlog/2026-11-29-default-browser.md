# 2026-11-29: Emblem can be the default web browser

The owner asked to make Emblem their default browser. It could not be: the 0.1.0 design had left it out (`2026-11-27-emblem-peel-icon-welcome-design.md`, call 5), the bundle declared no URL types, and the app had no code for a link another app opens. The owner chose to put it into 0.1.0 (the release was not published yet).

## What landed
- `xtask/src/bundle.rs` (gate file, owner-approved): `CFBundleURLTypes` with `http` and `https` (role Viewer), and `CFBundleDocumentTypes` for `public.html` and `public.xhtml` with `LSHandlerRank` Alternate, so "Open With > Emblem" is offered and Emblem never claims the person's `.html` files. A plist `Array` value in the writer and in the test parser. Tests read the keys back.
- `apps/emblem/src/links.rs` (macOS): GPUI's `Application::on_open_urls` (AppKit's `application:openURLs:`) has no app context, so `main.rs` registers a callback that pushes the text into a channel before `run`, and `links::consume` (a task on the main thread) opens each accepted link with `tab.new` from the window and brings the window to the front (`menu::bring_to_front`, the body of Bring All to Front). What opens (`openable`): `http`, `https`, and `file:` URLs on this machine that end in `.html`, `.htm`, `.xhtml`, `.xht`; at most 10 per request; everything else (`javascript:`, `data:`, `about:`, `emblem://`, other files, files on another host, garbage) is dropped and counted in the log. Four unit tests.
- Found while at it: the doc comment of `info_plist` had been split by an earlier edit; fixed.

## Checked live (a test copy of the bundle with its own bundle id, so no link could reach the owner's running Emblem)
Cold launch with a link: the tab opens and loads. A link to the running app: a new tab. A local `.html` file: a `file://` tab. A `.txt` file: nothing. The window came to the front each time.

## Not driven
Clicking a link in another app with Emblem as the default (the choice needs the owner's own confirmation in a macOS dialog); links while the profile is locked by another Emblem; private mode (links always open in a normal tab).

## Still open
- [decided-by-agent] Links open in a normal tab of the current space, in the foreground. A setting for "open in the background" or for private mode is not planned.
- The Welcome page still has no "make default" step (design call 5).
