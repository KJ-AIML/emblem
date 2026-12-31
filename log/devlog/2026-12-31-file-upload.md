# 2026-12-31: upload buttons open the system's file window (0.1.17)

The owner, on 0.1.16: Facebook's cover photo and Google's profile picture, a click on Upload, and nothing happens.

## Cause
WebKit on macOS has no file window of its own. It asks the web view's UI delegate (`webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:`), and Emblem never had that method. Apple's header says what happens then: "the web view will behave as if the user selected the Cancel button". So no upload button of any site has worked on the Mac since 0.1.0; it is not new in 0.1.16. No list of ours named it, and no test clicked an upload button. ADR-014 and the agent rules spoke of the file window as if it were there.

The other public methods of `WKUIDelegate` were compared with the header: this was the only one for macOS that was missing.

## What landed
- `emblem-web-wk/src/files.rs`: the page's request opens an `NSOpenPanel` as a sheet on the page's window. Several files for a `multiple` field, folders for a `webkitdirectory` one.
- WebKit's handler is called exactly once: with the files, or with nil (a cancel) whatever else happens.
- The file window goes when its page does: a new page, a crash, a closed tab.
- A page that is not on screen gets "cancelled", as before.

## `[decided-by-agent]`
- **An agent's click opens no file window.** WebKit takes an agent's click for a real one, so with this fix alone an agent that presses "Upload" would put a file window in front of the person. For five seconds after an agent acted in a page, its request is answered with a cancel, which is what an agent has always got. ADR-014 (an agent offers a file) stays the owner's to decide. The price: a person who presses Upload within five seconds of the agent's last act in the same page has to press again.
- **Every file can be picked.** What the field says about types (`accept="image/*"`) is not in WebKit's public parameters, only in private ones. The page checks what it gets.

## Windows
WebView2 shows its own file window, and Emblem does nothing about it: nothing to build, but nobody has tried it in the real app. `docs/emblem/windows-status.md` asks for it.

## Still open
- Greying out files the field does not take (private API).
- Dropping a file from Finder on a page: not tried.
