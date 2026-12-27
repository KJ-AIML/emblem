# 2026-12-26: a page in the middle of something keeps its tab awake (#114, shared code and Windows)

## What landed
- `Capabilities::live_work`: a web engine that has it says what its pages are in the middle of. WebView2 has it now. WebKit does not yet, so **the Mac behaves as before** until its own part lands (parity G-15).
- `cmds/live_work.rs`, `Hold`: sound, camera and microphone, typed text, and a video the page floats itself hold a tab, and let go again.
- The engine asks a page once, when it leaves the screen (`tab.askLiveWork`, internal). Until it answers, or if it never does, it is held. A pin on screen when its Space is left is asked first and then sleeps at once if nothing holds it.
- `emblem-web-wv2/src/live_work.rs`: asks every frame, those of other sites too, in an isolated world. A frame answers with one of four fixed words; the text never leaves the page.

## What WebView2 offers (Microsoft Learn, Win32 reference)
| Signal | Documented | Used |
|---|---|---|
| Sound | `ICoreWebView2_8` `IsDocumentPlayingAudio` and its event; true also while muted | that |
| Camera, microphone | only the request (`PermissionRequested`); nothing says that a capture runs or ended | the fallback: held from the grant until the page loads another document |
| Typed text | nothing found | the page is asked |
| A video the page floats itself | nothing found | the page is asked when it leaves the screen, and again when the sleeper would take it |

## Numbers
`signals.py`, release build, test world, sleep delay 1 minute, looked at after 2.5 minutes, one pass each. The plain page slept both times.

| The page | Before | After |
|---|---|---|
| Plays sound (Web Audio) | asleep | awake, playing |
| Plays sound (`<audio>`) | asleep | awake, playing |
| Camera and microphone | asleep | awake, capturing |
| Call with no sound and no capture | asleep | asleep (known limit) |
| Typed text, not sent | asleep | awake, text there |
| Video floated by the page | asleep | awake, floating |
| Video floated by Emblem | awake | awake |
| Waits on a dialog | awake | awake |
| Keep-awake site | awake | awake |
| Download | asleep, download goes on | asleep, download goes on |
| Pinned, plays sound, its Space is left | stopped, loaded again on return | played on, same page on return |
| Shares the screen | not tested (the request is never answered) | not tested (same) |

A page's answer took 140 to 185 ms in the live tests, page load of the next tab included.

## `[decided-by-agent]`
- The gap after a sound is 30 s: one one-shot timer per stop, no polling.
- Text counts when a field differs from what the page came with, when the browser marks it as changed by a person (React writes the text back as the default), or when it has the caret and is not empty. A rich editor with anything in it counts. So some pages are held for nothing (a search box a script filled); none is meant to be lost.
- An unanswered question also holds the tab under memory pressure.
- The answer only turns "floats a video" on. When the page takes its own video back, the sleeper finds out on one run and takes the tab on the next.
- `Target.getTargets` lists the frames of every tab, not only this page's. Only those inside a frame of the page are asked. Found by a live test.
- `emblem-testkit` is a dev-dependency of `emblem-web-wv2`: the live tests drive the real engine over the real pages.

## Brought up to date on 2026-12-28 (Mac agent)
- `main` with 0.1.7 and #168 merged in; four conflicts, all of them two additions side by side.
- #168 lets an agent wake a sleeping tab where it is. A pin woken like that in a Space not shown held nothing, so it went back to sleep as soon as its page committed. Now such a pin sleeps only when a hold of it just ended (`change`), with a test that failed before.
- Not run again after the merge: the live WebView2 tests and `signals.py` (no Windows PC until January). The Windows code compiles and is clean in clippy.

## Known limits
- A call with no sound and no capture; screen sharing.
- A granted camera or microphone holds the tab until the next page, also after the page let it go.
- Text in a closed shadow root is not seen, nor text an agent puts in a page that is already off screen.
- More than 32 frames: held, since the rest are not looked at.

## Still open
- The Mac part (G-15).
- #114 change A (60 s sleep) and change B wait for this one.
