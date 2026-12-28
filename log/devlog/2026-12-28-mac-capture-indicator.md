# 2026-12-28: the window shows what uses the camera, the microphone or the screen (#80)

The Mac part of what was left of #80, and the first run on a Mac of the question itself.

## The question, run for the first time on a Mac
The released 0.1.7 in a test world, WebKit's own test camera and microphone, real clicks:

| Step | Result |
|---|---|
| The page asks for both | one question, "Use your camera and microphone?", with the site's host |
| **Don't Allow** | the page gets `NotAllowedError`; asked again at the next click |
| **Allow** | the picture and the sound run |
| Asks again on the same page | no question |

## What landed
- **An indicator at the toolbar's right end:** a red icon for the camera, the microphone and the screen, and **Stop**. When it is another tab that captures, also one in another Space, its site is named and a click goes there.
- **The same icons on the tab** in the sidebar, the top strip and a pair; a red dot on a pin, which has no room for icons.
- `tab.stopCapture {id}` (window only) ends the capture; the page sees its tracks end. The site keeps its Allow.
- WebKit says what starts and stops (`WebEvent::InUse`, from the properties #114 already observes). Nothing polls.
- Windows is unchanged: WebView2 does not say when a capture ends, so nothing is shown there (G-16).

## A note that was wrong
The code and two devlogs said that WebKit on macOS refuses `getDisplayMedia`. By WebKit's source, a click opens **macOS's own picker**, and the page gets what the person picks, that time only. Seen in the released 0.1.7 only with the test devices, which skip the picker. `flags.site_permissions` has no part in it. The notes in the code are corrected.

## `[decided-by-agent]`
- **Stop** does not take the site's Allow back; that is in Settings > Privacy.
- A device the page muted is still shown.
- Red, as recording is elsewhere, though the theme keeps red for what is wrong.

## Not run
- A real camera, microphone or screen, and Google Meet: macOS asks the owner first.

## Still open in #80
- The site's choices in a panel at the address bar; location; screen sharing on Windows.
- macOS's own **Don't Allow** makes WebKit refuse the page without telling Emblem, so nothing on screen says why.
