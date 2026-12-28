# 2026-12-28: on the Mac too, a page in the middle of something keeps its tab awake (#114, G-15)

The Mac part of the signals. The shared code and the Windows part are in `2026-12-26-win-hold-signals.md`.

## What landed
- `emblem-web-wk/src/live_work.rs`, `Capabilities::live_work` on the Mac when this WebKit has what it needs.
- **Sound, camera, microphone, a shared screen:** WebKit says when they start and stop. The view's delegate observes four properties; nothing polls and no page is asked.
- **A video the page floats:** the view's own state, which the sleeper already asked for.
- **Typed text:** every frame is asked once, when the page leaves the screen. The script moved from the Windows crate to `emblem-engine` (`LIVE_WORK_SCRIPT`), so both ask the same question.

## What WebKit offers (asked of macOS 27.2)
| Signal | Used |
|---|---|
| Sound | `_isPlayingAudio` (private, observed); also right while the view is hidden |
| Camera, microphone | `cameraCaptureState`, `microphoneCaptureState` (public, observed) |
| Screen | `_displayCaptureState` (private, observed); run later the same day with WebKit's test screen (`2026-12-28-mac-capture-indicator.md`) |
| Frames, those of other sites too | `_frames:` (private) |
| Typed text | nothing found: the page is asked |

- **Better than on Windows:** a tab sleeps again as soon as the page lets the camera go. WebView2 does not say when a capture ends.
- WebKit tells the end of a capture up to 3 s late, and nothing at all when the next page takes the camera before that. The engine forgets the old page's capture when the new one commits, so the delegate then says again what WebKit says.

## Numbers
The real app, test worlds, sleep delay 1 minute, looked at after 2 minutes, one pass each.

| The page | 0.1.7 | Now |
|---|---|---|
| Plain | asleep | asleep |
| Plays sound (Web Audio) | asleep | awake, playing |
| Plays sound (`<audio>`) | asleep | awake, playing |
| Typed text, not sent | asleep | awake, text there |
| Video floated by the page | asleep | awake, floating |
| Pinned, plays sound, its Space is left | stopped, loaded again on return | played on |

- 9 live tests with real pages (`tests/wk/live_work.rs`), the Windows cases and two of the Mac's own. A page of up to three frames answers in about 40 ms.
- Every live WebKit test: 161 of 162 at first. `hidden_before_first_paint` failed the same without this change: it counted the user scripts of a page before a test world's views got the agent's frame tracker. Its number is corrected.
- Each of seven parts was broken on purpose, and a live test failed each time.

## `[decided-by-agent]`
- A device the page muted still counts as captured.
- More than 32 frames, or a frame that three tries could not ask: held.
- A question that is never answered (a page that hangs) does not keep a closed tab's view alive; a live test covers that.

## Not run
- A real camera or microphone: WebKit's own test devices, in the live tests. In the real app the camera was left out, since macOS would have asked.
- The full 15 minutes of the default sleep delay.

## Still open
- #114 change A (a Space left for 60 s goes to sleep) has what it waited for on both platforms. Text an agent types into a page that is already off screen is not seen by any of this, and matters more once A is on.
